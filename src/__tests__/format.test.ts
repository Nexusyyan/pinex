import { describe, expect, it } from "vitest";
import {
  detectHotkeyConflicts,
  formatBytes,
  formatDurationSeconds,
  formatHotkeyDisplay,
  formatHotkeyKeycaps,
  formatMagnifierSample,
  getDefaultHotkeys,
  normalizeAccelerator,
  recordHotkeyFromKeyEvent,
  renderFilenameTemplate,
  resolveEffectiveLocale,
  resolveEffectiveTheme,
  resolveQueryOverrides,
} from "../lib/format";

describe("memory and duration formatters", () => {
  it("formats byte sizes accurately across units", () => {
    expect(formatBytes(0)).toBe("0 B");
    expect(formatBytes(-5)).toBe("0 B");
    expect(formatBytes(512)).toBe("512 B");
    expect(formatBytes(1536)).toBe("1.5 KB");
    expect(formatBytes(15 * 1024 * 1024)).toBe("15.0 MB");
    expect(formatBytes(2 * 1024 * 1024 * 1024)).toBe("2.00 GB");
    expect(formatBytes(470.83 * 1024 * 1024 * 1024)).toBe("470.83 GB");
  });

  it("formats durations concisely", () => {
    expect(formatDurationSeconds(15)).toBe("15s");
    expect(formatDurationSeconds(180)).toBe("3m");
    expect(formatDurationSeconds(195)).toBe("3m 15s");
  });
});

describe("hotkey formatting, recording, and conflict detection", () => {
  it("normalizes and formats platform-specific hotkey strings", () => {
    expect(normalizeAccelerator("shift+cmdorctrl+a")).toBe(
      "CommandOrControl+Shift+A",
    );
    expect(formatHotkeyDisplay("CommandOrControl+Shift+A", "macos")).toBe(
      "Cmd + Shift + A",
    );
    expect(formatHotkeyDisplay("CommandOrControl+Shift+A", "windows")).toBe(
      "Ctrl + Shift + A",
    );
    expect(formatHotkeyDisplay("Alt+T", "macos")).toBe("Option + T");
    expect(formatHotkeyDisplay("Alt+T", "windows")).toBe("Alt + T");
    expect(formatHotkeyKeycaps("CommandOrControl+Shift+1", "macos")).toEqual([
      "\u2318",
      "\u21E7",
      "1",
    ]);
    expect(formatHotkeyKeycaps("CommandOrControl+Shift+A", "windows")).toEqual([
      "Ctrl",
      "Shift",
      "A",
    ]);
    expect(formatMagnifierSample("hex")).toBe("#10B981");
    expect(formatMagnifierSample("rgb")).toBe("rgb(16, 185, 129)");
    expect(formatMagnifierSample("hsl")).toBe("hsl(160, 84%, 39%)");
  });

  it("records valid modifier combinations and ignores bare characters", () => {
    expect(
      recordHotkeyFromKeyEvent({
        key: "Escape",
        code: "Escape",
        ctrlKey: false,
        metaKey: false,
        altKey: false,
        shiftKey: false,
      }),
    ).toEqual({ action: "cancel" });

    expect(
      recordHotkeyFromKeyEvent({
        key: "Backspace",
        code: "Backspace",
        ctrlKey: false,
        metaKey: false,
        altKey: false,
        shiftKey: false,
      }),
    ).toEqual({ action: "clear", accelerator: "" });

    expect(
      recordHotkeyFromKeyEvent({
        key: "a",
        code: "KeyA",
        ctrlKey: false,
        metaKey: false,
        altKey: false,
        shiftKey: false,
      }),
    ).toEqual({ action: "ignore" });

    expect(
      recordHotkeyFromKeyEvent({
        key: "K",
        code: "KeyK",
        ctrlKey: false,
        metaKey: true,
        altKey: false,
        shiftKey: true,
      }),
    ).toEqual({ action: "commit", accelerator: "CommandOrControl+Shift+K" });
  });

  it("detects duplicate hotkey bindings cleanly", () => {
    const defaults = getDefaultHotkeys("macos");
    expect(detectHotkeyConflicts(defaults)).toEqual({});

    const conflicting = {
      ...defaults,
      pin_clipboard: "shift+cmdorctrl+1",
    };
    const result = detectHotkeyConflicts(conflicting);
    expect(result.capture_region).toEqual(["pin_clipboard"]);
    expect(result.pin_clipboard).toEqual(["capture_region"]);
    expect(result.record_screen).toBeUndefined();
  });
});

describe("filename template rendering", () => {
  it("expands date placeholders and appends the proper extension", () => {
    const fixedDate = new Date(2026, 10, 28, 9, 5, 4);
    expect(
      renderFilenameTemplate("pinex_{yyyy}{MM}{dd}_{HH}{mm}{ss}", "png", fixedDate),
    ).toBe("pinex_20261128_090504.png");
    expect(
      renderFilenameTemplate("pinex_{YYYY}{MM}{DD}_{HH}{mm}{ss}", "png", fixedDate),
    ).toBe("pinex_20261128_090504.png");
    expect(renderFilenameTemplate("shot_{YYYY}-{MM}", "jpeg", fixedDate)).toBe(
      "shot_2026-11.jpg",
    );
    expect(renderFilenameTemplate("clip_{DD}", "webp", fixedDate)).toBe(
      "clip_28.webp",
    );
  });

  it("sanitizes unsafe path characters from templates", () => {
    const fixedDate = new Date(2026, 0, 2, 3, 4, 5);
    expect(renderFilenameTemplate("a/b:c*d", "png", fixedDate)).toBe(
      "a_b_c_d.png",
    );
  });
});

describe("URL query overrides and theme/locale resolution", () => {
  it("parses theme, locale, platform, and tab preview overrides", () => {
    expect(
      resolveQueryOverrides(
        "?theme=dark&locale=zh-CN&platform=macos&tab=memory",
      ),
    ).toEqual({
      theme: "dark",
      locale: "zh-CN",
      platform: "macos",
      tab: "memory",
    });

    expect(
      resolveQueryOverrides("?theme=invalid&locale=fr&platform=linux&tab=nope"),
    ).toEqual({});
  });

  it("resolves theme and locale with override precedence", () => {
    expect(resolveEffectiveTheme("system", true)).toBe("dark");
    expect(resolveEffectiveTheme("light", true, "dark")).toBe("dark");
    expect(resolveEffectiveLocale("auto", "zh-CN")).toBe("zh-CN");
    expect(resolveEffectiveLocale("auto", "en-US")).toBe("en");
    expect(resolveEffectiveLocale("en", "en-US", "zh-CN")).toBe("zh-CN");
  });
});
