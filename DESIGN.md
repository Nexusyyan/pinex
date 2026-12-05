---
name: "Pinex"
description: "Ultra-low-memory cross-platform screenshot, vector annotation, floating pin, native OCR, scrolling capture, and screen recording utility"
preset: "02-fluent-win11"
pinned: true
accent_override: null
colors:
  bg-canvas-light: "#fbfbfb"
  bg-canvas-dark: "#2b2b2b"
  accent-light: "#0067c0"
  accent-dark: "#60cdff"
  text-primary-light: "#1a1a1a"
  text-primary-dark: "#ffffff"
typography:
  body:
    fontFamily: "\"Segoe UI Variable Text\", \"Segoe UI Variable\", \"Segoe UI\", -apple-system, BlinkMacSystemFont, \"SF Pro Text\", \"Microsoft YaHei UI\", \"PingFang SC\", system-ui, sans-serif"
    fontSize: "14px"
    fontWeight: 400
    lineHeight: 1.45
  mono:
    fontFamily: "\"Cascadia Mono\", \"Cascadia Code\", \"SF Mono\", Consolas, monospace"
    fontSize: "12px"
    fontWeight: 400
rounded:
  sm: "4px"
  md: "6px"
  lg: "8px"
spacing:
  unit: "4px"
---

# Design System: Pinex

## Brand Identity & Logo

- **Official Brand Name**: **Pinex** (CLI/crate/repo slug: `pinex`, bundle ID: `io.github.nexusyyan.pinex`)
- **Visual Metaphor**: **Aperture Viewfinder (P2)** on the unified **Ceramic-White G2 Squircle Tile** (`#ffffff` -> `#feffff` -> `#f0f9ff` with subtle `#38bdf8` radial sky wash and `#cbd5e1` hairline rim, sharing identical G2 squircle geometry with sibling apps Bypax and Palex): four open rounded cool-spectrum capture corners (`#2dd4bf` -> `#0ea5e9` -> `#2563eb`) framing a luminous emerald-to-cyan focus jewel (`#34d399` -> `#06b6d4`) with soft specular highlight.
- **Master Vector**: `src-tauri/icons/logo.svg` (`1024x1024` macOS G2 squircle framing) and `src-tauri/icons/pinex-tray.svg` (`24x24` `currentColor` monochrome glyph)
- **Reproducible Generator**: `scripts/generate-pinex-assets.mjs`
- **Synced Surfaces**:
  - Desktop icons: `src-tauri/icons/{icon.icns, icon.ico, icon.png, 32x32.png, 64x64.png, 128x128.png, 128x128@2x.png}`
  - All-platform full-color transparent system tray icons: `src-tauri/icons/tray-color{,-active,-warn}.png` (`48x48` high-DPI for Windows/Linux) and `src-tauri/icons/tray-color-2x{,-active,-warn}.png` (`44x44 @2x` for macOS with `icon_as_template = false`) with knockout emerald (`active`) and amber (`warn`) status dots
  - Web favicon: `public/favicon.svg` (small-size optical full-bleed framing)
  - In-app brand component: `src/components/BrandLogo.tsx` (supports `variant="mono"` and `variant="tile"`)
  - GitHub Social Preview: `assets/social-preview.svg` and `assets/social-preview.png` (`1280x640`)

## Overview

**Pinned Visual World:** Locked to `ui-style-presets/02-fluent-win11` (`pinned: true`).
Do not re-roll or substitute this aesthetic in `impeccable` or `interface-design`.
Use those skills strictly for craft quality, states, accessibility, and audits.

**Creative North Star:** "Native WinUI 3 Desktop Instrument" -- unmistakable Windows 11 materiality built from low-contrast Mica backdrop chrome, an inset rounded content layer, tactile bottom-stroked WinUI controls, and Acrylic translucent flyouts, paired with respectful macOS native vibrancy and traffic-light titlebar ergonomics when running on macOS.

## Colors

Canonical token source: `src/styles/tokens.css` (copied verbatim from `ui-style-presets/resources/tokens/02-fluent-win11.css`).
No accent override is applied (`accent_override: null`).

- **Mica shell backdrop**: Neutral base (`#f3f3f3` light / `#202020` dark) layered with whisper-low radial wallpaper tints (`--fluent-mica-t1`, `--fluent-mica-t2`).
- **Content layer & cards**: Content canvas sits on `--ui-bg-canvas` (`#fbfbfb` light / `#2b2b2b` dark) separated from Mica chrome by `1px solid var(--fluent-layer-stroke)` and an `8px` top-left continuous radius. Elevated cards use `--ui-bg-surface` (`#ffffff` light / `#343434` dark).
- **Dark accent contrast inversion**: Fluent Light uses deep `#0067c0` with `#ffffff` ink; Fluent Dark switches to luminous sky `#60cdff` with **dark `#0a0a0a` ink** (`--ui-on-accent`) to keep contrast >= 4.5:1 and authentic to WinUI 3.
- **Semantic status**: WinUI-native green (`#0f7b0f` / `#6ccb5f`), amber (`#9d5d00` / `#fce100`), red (`#c42b1c` / `#ff99a4`) paired with iconography and clear text labels.

## Typography

- **Windows**: `"Segoe UI Variable Display"` for page/dialog headings (`20px-24px`, `600`) and `"Segoe UI Variable Text"` for body (`14px / 20px`), controls (`13px`), and metadata (`12px`). Mono: `"Cascadia Mono", Consolas, monospace`.
- **macOS (`[data-platform="macos"]`)**: Native system font stack (`-apple-system, BlinkMacSystemFont, "SF Pro Text", "PingFang SC", system-ui, sans-serif`) for body and `"SF Mono", ui-monospace, monospace` for telemetry, shortcut chips, and pixel/memory figures.
- **Numeric discipline**: `font-variant-numeric: tabular-nums` (`.ui-tabular`) on all live memory RSS numbers, pin pixel bytes, coordinates, zoom percentages, and durations.

## Layout

- **Shell metrics**: `48px` frameless titlebar sitting on `.ui-mica-backdrop`, `264px` NavigationView sidebar (collapsing smoothly to a `64px` compact icon rail below `1240px` or narrow `720px` viewports), `40px` nav items, `32px` standard buttons/inputs, `52px` list/settings rows.
- **Windows chrome (`[data-platform="windows"]`)**: Frameless window (`decorations: false`, `shadow: true`) with authentic right-aligned `46x48px` minimize/maximize/close caption buttons (`#c42b1c` close hover).
- **macOS native chrome (`[data-platform="macos"]`)**:
  - Uses native `TitleBarStyle::Overlay` with `hidden_title(true)` so macOS draws authentic red/yellow/green traffic lights cleanly.
  - Reserves a traffic-light safe inset (`padding-left: 78px`) on the left side of the `48px` titlebar; NEVER renders duplicate Windows minimize/maximize/close caption buttons or redundant app title text over the traffic lights.
  - Applies subtle translucent sidebar/titlebar vibrancy finish while keeping the `02-fluent-win11` semantic surface ramp, `4px`/`8px` geometry, and accent contrast contract intact.
  - Native capture overlays and pinned windows (`pinex-native-ui`) use zero-WebView `NSPanel` with `NSVisualEffectView` (`hudWindow` material) on macOS and Win32/DWM Acrylic styling on Windows, both honoring the `#0067c0` / `#60cdff` active highlight and `4px`/`8px` corner geometry.

## Elevation & Depth

- **Single depth strategy**: Mica-to-Layer planar separation + WinUI elevation-bevel control borders (`1px solid var(--ui-border-control)` with stronger bottom stroke `border-bottom-color: var(--fluent-ctl-stroke-b)`).
- **Acrylic reserved for transient surfaces**: Apply `backdrop-filter: blur(40px) saturate(1.8)` + `--fluent-flyout-bg` + `--ui-shadow-popover` ONLY to transient flyouts, popovers, or floating HUD toolbars, never to main settings cards or tables.

## Shapes

- **Radius ladder (WinUI 3 standard)**:
  - `3px`: vertical NavigationView accent pill (`3px x 16px`, `border-radius: 2px`)
  - `4px` (`--ui-radius-sm`): buttons, inputs, nav items, chips, focus/hover tiles, tool buttons
  - `6px` (`--ui-radius-md`): segmented control track and list rows
  - `8px` (`--ui-radius-lg`): content layer top-left corner, cards, flyouts, dialogs, toasts, floating capture toolbars
  - `9999px` (`--ui-radius-pill`): strictly reserved for ToggleSwitch tracks and compact status pills (never primary CTA buttons)
- Never use `border-radius >= 20px` on containers or cards.

## Components

1. **TitleBar & Platform Window Controls**: `48px` Mica header with brand mark, ephemeral Settings badge, platform-appropriate window controls (native traffic lights on macOS, `46x48px` Win11 caption controls on Windows), and compact utility actions.
2. **NavigationView Sidebar**: 7 focused Settings panes (`General`, `Hotkeys`, `Capture & Pin`, `Output & Palex`, `OCR & Scroll`, `Recording`, `Memory Diagnostics`). Active item displays `--fluent-nav-sel` and the exclusive `3px x 16px` left vertical accent pill.
3. **WinUI ToggleSwitch & Segmented Control**: `40x20px` ToggleSwitch with hover knob growth (`14px`) and active knob stretch (`17x14px`); sliding-thumb segmented control for theme, format, and mode selectors.
4. **Buttons & Bottom-Accent Inputs**: `32px` controls with `4px` radius and directional bottom-stroke borders; focused text/hotkey inputs underline with `border-bottom: 2px solid var(--ui-accent)`.
5. **Settings Cards & Rows**: Grouped `8px`-rounded `--ui-bg-surface` setting cards with hairline separators and right-aligned controls.
6. **Telemetry Strip & Memory Diagnostics**: Tabular-numeral live RSS, active pin buffer memory, ephemeral WebView/worker status badges, and one-click cache release / close-all-pins actions.
7. **Inline SVG Iconography**: Monochrome `currentColor` icons at `1.5px` stroke width (`16px`/`20px` grid); zero emoji in UI chrome.
8. **Dialogs & Transient Toasts**: WinUI `ContentDialog` anatomy (`--ui-bg-elevated` body + `--fluent-dialog-foot` balanced action bar) and `8px`-rounded status toasts.

## Do's and Don'ts

### Named Invariants & Drift Guardrails

- **The Directional Bottom-Stroke Rule**: Buttons, cards, and inputs carry a slightly stronger bottom border (`--fluent-ctl-stroke-b` / `--fluent-input-b`), and focused text inputs underline with a `2px` bottom accent stroke instead of a heavy glowing outer ring.
- **The Accent-Pill-On-Nav-Only Rule**: The `3px x 16px` vertical accent indicator belongs strictly to WinUI `NavigationView` items -- never place vertical colored stripes onto cards, alerts, or table rows.
- **The Crisp-4px-Control Rule**: Standard buttons, inputs, nav items, and chips stay at `4px` radius (`8px` for containers/dialogs). Pill-shaped (`9999px`) primary buttons belong to Material 3, never Windows 11 Fluent.
- **The Dark-Mode Sky-On-Ink Rule**: In dark mode, `--ui-accent` shifts to luminous `#60cdff` and button text on it MUST invert to `#0a0a0a`.
- **The Platform-Native Chrome Rule**: On macOS, honor native traffic lights with left titlebar inset and never render duplicate Windows caption buttons; on Windows, use native `46x48px` caption controls.

### Do
- **Do** give the outer window chrome `.ui-mica-backdrop` and nest the main workspace inside an `8px` top-left rounded `--ui-bg-canvas` layer.
- **Do** use Fluent's deceleration curve `cubic-bezier(0.1, 0.9, 0.2, 1)` and tactile ToggleSwitch knob press-stretch.
- **Do** format modal footers with a distinct `--fluent-dialog-foot` band and balanced action buttons.
- **Do** keep Settings UI strictly ephemeral (created on demand, destroyed on close).

### Don't
- **Don't** make primary CTA buttons full pills (`rounded-full`) or give cards `20px+` radii.
- **Don't** put heavy `backdrop-filter` glass blur over main settings cards or forms (keep blur strictly on transient Acrylic flyouts and native macOS HUD overlays).
- **Don't** use pure white text on `#60cdff` dark-mode accent buttons.
- **Don't** render Windows minimize/maximize/close buttons when `[data-platform="macos"]` is active.
