import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import App from "../App";
import {
  getConfig,
  getMockLastCopiedHistoryId,
  getMockLastRevealedHistoryId,
  listActivePins,
  markMockHistoryOriginalMissing,
  resetMockIpcState,
  setMockNextSaveAsResult,
  setMockOccupiedHotkeys,
} from "../lib/ipc";
import zhCN from "../locales/zh-CN.json";

describe("App Settings & Memory Diagnostics smoke tests", () => {
  beforeEach(() => {
    resetMockIpcState();
    window.history.replaceState({}, "", "/");
  });

  afterEach(() => {
    cleanup();
  });

  it("renders General settings and switches smoothly across all 7 navigation panes", async () => {
    const user = userEvent.setup();
    render(<App />);

    expect(await screen.findByRole("heading", { level: 1, name: "General" })).toBeInTheDocument();

    const navOrder: Array<{ nav: string; heading: string }> = [
      { nav: "Hotkeys", heading: "Hotkeys" },
      { nav: "Capture & Pin", heading: "Capture & Pin" },
      { nav: "Output & Palex", heading: "Output & Palex" },
      { nav: "OCR & Scroll", heading: "OCR & Scroll" },
      { nav: "Recording", heading: "Recording" },
      { nav: "Memory Diagnostics", heading: "Memory Diagnostics" },
      { nav: "General", heading: "General" },
    ];

    for (const step of navOrder) {
      await user.click(screen.getByRole("button", { name: step.nav }));
      expect(
        screen.getByRole("heading", { level: 1, name: step.heading }),
      ).toBeInTheDocument();
    }
  });

  it("applies URL query overrides for dark theme, zh-CN locale, and macOS platform", async () => {
    window.history.replaceState(
      {},
      "",
      "/?theme=dark&locale=zh-CN&platform=macos&tab=memory",
    );
    render(<App />);

    expect(
      await screen.findByRole("heading", { level: 1, name: zhCN["memory.title"] }),
    ).toBeInTheDocument();
    expect(document.documentElement.getAttribute("data-theme")).toBe("dark");
    expect(document.documentElement.getAttribute("data-platform")).toBe("macos");
    expect(document.documentElement.lang).toBe("zh-CN");
    expect(
      screen.queryByRole("button", { name: zhCN["titlebar.minimize"] }),
    ).not.toBeInTheDocument();
  });

  it("shows Windows caption buttons in windows preview mode and interacts with switches and memory controls", async () => {
    const user = userEvent.setup();
    window.history.replaceState({}, "", "/?theme=light&locale=en&platform=windows");
    render(<App />);

    expect(await screen.findByRole("heading", { level: 1, name: "General" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Minimize window" })).toBeInTheDocument();
    expect(
      screen.getByText("C:\\Users\\demo\\AppData\\Roaming\\pinex"),
    ).toBeInTheDocument();

    const launchSwitch = screen.getByRole("switch", { name: "Launch at Login" });
    expect(launchSwitch).toHaveAttribute("aria-checked", "false");
    await user.click(launchSwitch);
    expect(launchSwitch).toHaveAttribute("aria-checked", "true");

    await user.click(screen.getByRole("button", { name: "Hotkeys" }));
    const recordBtn = screen.getByRole("button", {
      name: /Capture Region - Record/i,
    });
    await user.click(recordBtn);
    fireEvent.keyDown(window, {
      key: "P",
      code: "KeyP",
      ctrlKey: true,
      shiftKey: true,
    });
    await waitFor(() => {
      expect(recordBtn).toHaveAttribute("aria-pressed", "false");
    });

    await user.click(screen.getByRole("button", { name: "Memory Diagnostics" }));
    expect(screen.getByText("#1")).toBeInTheDocument();

    await user.click(
      screen.getByRole("button", { name: "Release Idle Pin Caches" }),
    );
    await waitFor(() => {
      expect(screen.getAllByText("Compressed").length).toBeGreaterThanOrEqual(2);
    });

    await user.click(screen.getByRole("button", { name: "Close All Pins" }));
    await waitFor(() => {
      expect(
        screen.getByText(/No active pin windows/i),
      ).toBeInTheDocument();
    });
  });

  it("renders Live Pin Preview in Capture & Pin and Palex Handoff in Output & Palex", async () => {
    const user = userEvent.setup();
    window.history.replaceState({}, "", "/?theme=dark&locale=en&platform=macos&tab=capture-pin");
    render(<App />);

    expect(
      await screen.findByRole("heading", { level: 1, name: "Capture & Pin" }),
    ).toBeInTheDocument();
    expect(screen.getByLabelText("Live Pin Preview")).toBeInTheDocument();
    expect(screen.getByText(/Opacity 100% \| Shadow On/i)).toBeInTheDocument();

    const shadowSwitch = screen.getByRole("switch", {
      name: "Native Window Drop Shadow",
    });
    await user.click(shadowSwitch);
    expect(screen.getByText(/Opacity 100% \| Shadow Off/i)).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Output & Palex" }));
    expect(screen.getByText("Handoff Active")).toBeInTheDocument();
  });

  it("renders Custom Tray Popover with macOS permission alert and interactive pin controls", async () => {
    const user = userEvent.setup();
    window.history.replaceState(
      {},
      "",
      "/?view=tray&theme=dark&locale=zh-CN&platform=macos&guide=permissions",
    );
    render(<App />);

    expect(
      await screen.findByRole("dialog", { name: zhCN["app.name"] }),
    ).toBeInTheDocument();
    expect(document.documentElement.getAttribute("data-view")).toBe("tray");
    expect(document.documentElement.getAttribute("data-theme")).toBe("dark");

    // Permission callout banner is shown when macOS Screen Recording is missing.
    expect(await screen.findByRole("alert")).toBeInTheDocument();
    expect(screen.getByText(zhCN["tray.permBannerTitle"])).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: zhCN["tray.permBannerAction"] }),
    ).toBeInTheDocument();

    // 2x2 quick action tiles render with localized labels.
    expect(
      screen.getByRole("button", { name: new RegExp(zhCN["tray.actionCapture"]) }),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: new RegExp(zhCN["tray.actionPin"]) }),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: new RegExp(zhCN["tray.actionScroll"]) }),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: new RegExp(zhCN["tray.actionRecordStart"]) }),
    ).toBeInTheDocument();

    // Active pins click-through toggle and clear action update state.
    const clickThroughBtn = screen.getByRole("button", {
      name: zhCN["tray.clickThrough"],
    });
    expect(clickThroughBtn).toHaveAttribute("aria-pressed", "false");
    await user.click(clickThroughBtn);
    await waitFor(() => {
      expect(clickThroughBtn).toHaveAttribute("aria-pressed", "true");
    });

    await user.click(screen.getByRole("button", { name: zhCN["tray.clearPins"] }));
    await waitFor(() => {
      expect(screen.getByText(zhCN["tray.pinsZero"])).toBeInTheDocument();
    });
  });

  it("renders Custom Tray Popover cleanly on Windows without macOS TCC banner", async () => {
    window.history.replaceState(
      {},
      "",
      "/?view=tray&theme=light&locale=en&platform=windows",
    );
    render(<App />);

    expect(await screen.findByRole("dialog", { name: "Pinex" })).toBeInTheDocument();
    expect(await screen.findByText("Ready")).toBeInTheDocument();
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: /Capture Region/i })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Quit Pinex" })).toBeInTheDocument();
  });

  it("provides interactive macOS permission onboarding guide in General settings", async () => {
    const user = userEvent.setup();
    window.history.replaceState(
      {},
      "",
      "/?tab=general&theme=light&locale=zh-CN&platform=macos&guide=permissions",
    );
    render(<App />);

    expect(
      await screen.findByText(zhCN["general.permGuideTitle"]),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: zhCN["general.permRevealApp"] }),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: zhCN["general.permRelaunchApp"] }),
    ).toBeInTheDocument();

    // Authorizing Screen Recording updates badge and hides Relaunch button.
    await user.click(
      screen.getByRole("button", { name: zhCN["general.permAuthorizeBtn"] }),
    );
    await waitFor(() => {
      expect(
        screen.queryByRole("button", { name: zhCN["general.permRelaunchApp"] }),
      ).not.toBeInTheDocument();
    });

    // Enabling Accessibility hides the 3-step onboarding panel once both are granted.
    await user.click(
      screen.getByRole("button", { name: zhCN["general.permEnableBtn"] }),
    );
    await waitFor(() => {
      expect(
        screen.queryByText(zhCN["general.permGuideTitle"]),
      ).not.toBeInTheDocument();
    });
  });

  it("checks for updates and displays available update actions in Settings and Tray", async () => {
    const user = userEvent.setup();
    window.history.replaceState(
      {},
      "",
      "/?tab=general&theme=light&locale=en&platform=windows",
    );
    const { unmount } = render(<App />);

    const checkBtn = await screen.findByRole("button", { name: /Check for Updates/i });
    await user.click(checkBtn);
    expect(await screen.findByText("Up to date")).toBeInTheDocument();

    const autoToggle = screen.getByRole("switch", {
      name: /Check automatically on startup/i,
    });
    expect(autoToggle).toHaveAttribute("aria-checked", "true");
    await user.click(autoToggle);
    expect(autoToggle).toHaveAttribute("aria-checked", "false");
    unmount();

    resetMockIpcState();
    window.history.replaceState(
      {},
      "",
      "/?tab=general&theme=dark&locale=en&platform=macos&update=available",
    );
    const { unmount: unmountAvail } = render(<App />);
    expect(await screen.findByText("v0.2.0 available")).toBeInTheDocument();
    const installBtn = screen.getByRole("button", { name: /Install & Relaunch v0\.2\.0/i });
    await user.click(installBtn);
    expect(await screen.findByRole("progressbar")).toBeInTheDocument();
    const cancelBtn = screen.getByRole("button", { name: /^Cancel$/i });
    await user.click(cancelBtn);
    expect(await screen.findByText("v0.2.0 available")).toBeInTheDocument();
    unmountAvail();

    resetMockIpcState();
    window.history.replaceState(
      {},
      "",
      "/?tab=general&theme=light&locale=zh-CN&platform=windows&portable=1&update=available",
    );
    const { unmount: unmountPortable } = render(<App />);
    expect(await screen.findByText(zhCN["app.portableBadge"])).toBeInTheDocument();
    expect(
      screen.getByText(zhCN["general.updatesPortableInPlaceHint"]),
    ).toBeInTheDocument();
    const portableInstallBtn = screen.getByRole("button", {
      name: zhCN["general.updatesInstallBtn"].replace("{version}", "0.2.0"),
    });
    await user.click(portableInstallBtn);
    expect(await screen.findByRole("progressbar")).toBeInTheDocument();
    unmountPortable();

    resetMockIpcState();
    window.history.replaceState(
      {},
      "",
      "/?view=tray&theme=dark&locale=en&platform=windows&update=available",
    );
    render(<App />);
    expect(await screen.findByText("Update v0.2.0")).toBeInTheDocument();
  });

  it("persists pin scroll_action opacity setting and updates Live Pin Preview readout", async () => {
    const user = userEvent.setup();
    window.history.replaceState({}, "", "/?theme=light&locale=en&platform=windows&tab=capture-pin");
    render(<App />);

    expect(
      await screen.findByRole("heading", { level: 1, name: "Capture & Pin" }),
    ).toBeInTheDocument();
    expect(screen.getByText(/Wheel: Zoom Scale/i)).toBeInTheDocument();

    await user.click(screen.getByRole("radio", { name: "Adjust Opacity" }));
    await waitFor(async () => {
      const saved = await getConfig("windows");
      expect(saved.pin.scroll_action).toBe("opacity");
    });
    expect(screen.getByText(/Wheel: Adjust Opacity/i)).toBeInTheDocument();
  });

  it("reverts conflicting and OS-occupied hotkeys and displays structured conflict alert", async () => {
    const user = userEvent.setup();
    window.history.replaceState({}, "", "/?theme=light&locale=en&platform=windows&tab=hotkeys");
    setMockOccupiedHotkeys(["Ctrl+Shift+X"], "windows");
    render(<App />);

    expect(await screen.findByRole("heading", { level: 1, name: "Hotkeys" })).toBeInTheDocument();

    // 1. OS-occupied hotkey rejects save, preserves previous Ctrl+Shift+A, and shows alert banner.
    const recordBtn = screen.getByRole("button", {
      name: /Capture Region - Record/i,
    });
    await user.click(recordBtn);
    fireEvent.keyDown(window, {
      key: "X",
      code: "KeyX",
      ctrlKey: true,
      shiftKey: true,
    });

    const occupiedAlert = await screen.findByRole("alert");
    expect(occupiedAlert).toHaveTextContent(/Capture Region/i);
    expect(occupiedAlert).toHaveTextContent(/already in use/i);
    expect((await getConfig("windows")).hotkeys.capture_region).toBe("Ctrl+Shift+A");

    // 2. Duplicate hotkey (Ctrl+Shift+P already bound to Pin Clipboard) also rejects and reverts.
    await user.click(recordBtn);
    fireEvent.keyDown(window, {
      key: "P",
      code: "KeyP",
      ctrlKey: true,
      shiftKey: true,
    });

    await waitFor(() => {
      const dupAlert = screen.getByRole("alert");
      expect(dupAlert).toHaveTextContent(/Capture Region/i);
      expect(dupAlert).toHaveTextContent(/Pin Clipboard to Screen/i);
    });
    expect((await getConfig("windows")).hotkeys.capture_region).toBe("Ctrl+Shift+A");
  });

  it("displays three capture history states, runs original actions, previews legacy/missing entries, and runs one-off Save As", async () => {
    const user = userEvent.setup();
    window.history.replaceState(
      {},
      "",
      "/?theme=light&locale=en&platform=windows&tab=output-palex",
    );
    render(<App />);

    expect(
      await screen.findByRole("heading", { level: 1, name: "Output & Palex" }),
    ).toBeInTheDocument();

    // Default state: local history is OFF (zero extra disk writes banner shown).
    expect(
      screen.getByText(/Zero history files or thumbnails are written to disk/i),
    ).toBeInTheDocument();

    // Enable history toggle and verify all 3 distinct states render.
    const historyToggle = screen.getByRole("switch", {
      name: /Enable Local History Ring/i,
    });
    await user.click(historyToggle);

    const historyList = await screen.findByRole("list", {
      name: /Recent Captures \(3\)/i,
    });
    const rows = within(historyList).getAllByRole("listitem");
    expect(rows).toHaveLength(3);

    const originalRow = rows[0];
    const thumbOnlyRow = rows[1];
    const missingRow = rows[2];

    expect(originalRow).toHaveAttribute("data-original-state", "original_available");
    expect(within(originalRow).getByText("Original available")).toBeInTheDocument();
    expect(within(originalRow).getByText("3840 x 2160")).toBeInTheDocument();

    expect(thumbOnlyRow).toHaveAttribute("data-original-state", "thumbnail_only");
    expect(within(thumbOnlyRow).getByText("Thumbnail only")).toBeInTheDocument();
    expect(
      within(thumbOnlyRow).getByRole("button", { name: /Copy Original/i }),
    ).toBeDisabled();
    expect(
      within(thumbOnlyRow).getByRole("button", { name: /Pin Original/i }),
    ).toBeDisabled();
    expect(
      within(thumbOnlyRow).getByRole("button", { name: /Locate/i }),
    ).toBeDisabled();

    expect(missingRow).toHaveAttribute("data-original-state", "original_missing");
    expect(within(missingRow).getByText("File missing")).toBeInTheDocument();
    expect(
      within(missingRow).getByRole("button", { name: /Copy Original/i }),
    ).toBeDisabled();

    // Re-copy, Re-pin, and Locate work on original_available entry.
    const initialPinCount = (await listActivePins()).length;
    await user.click(
      within(originalRow).getByRole("button", { name: /Copy Original/i }),
    );
    await waitFor(() => {
      expect(getMockLastCopiedHistoryId()).toBe("hist-01");
    });

    await user.click(
      within(originalRow).getByRole("button", { name: /Pin Original/i }),
    );
    await waitFor(async () => {
      const pins = await listActivePins();
      expect(pins.length).toBe(initialPinCount + 1);
      expect(pins[pins.length - 1].width).toBe(3840);
      expect(pins[pins.length - 1].height).toBe(2160);
    });

    await user.click(within(originalRow).getByRole("button", { name: /Locate/i }));
    await waitFor(() => {
      expect(getMockLastRevealedHistoryId()).toBe("hist-01");
    });

    // Legacy thumbnail-only entry opens preview modal cleanly.
    await user.click(within(thumbOnlyRow).getByRole("button", { name: /^Preview$/i }));
    const thumbDialog = await screen.findByRole("dialog");
    expect(within(thumbDialog).getByText("Thumbnail only")).toBeInTheDocument();
    expect(within(thumbDialog).getByRole("img")).toBeInTheDocument();
    await user.click(
      within(thumbDialog).getAllByRole("button", { name: /^Close$/i })[1],
    );
    await waitFor(() => {
      expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    });

    // Missing-original entry also opens preview modal cleanly with missing-file banner.
    await user.click(within(missingRow).getByRole("button", { name: /^Preview$/i }));
    const missingDialog = await screen.findByRole("dialog");
    expect(within(missingDialog).getByText("File missing")).toBeInTheDocument();
    expect(within(missingDialog).getByRole("img")).toBeInTheDocument();
    await user.click(
      within(missingDialog).getAllByRole("button", { name: /^Close$/i })[1],
    );
    await waitFor(() => {
      expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    });

    // One-off Save As from Original preview exports JPEG without mutating default PNG format,
    // and cancel leaves defaults untouched.
    await user.click(within(originalRow).getByRole("button", { name: /^Preview$/i }));
    const origDialog = await screen.findByRole("dialog");
    setMockNextSaveAsResult({
      path: "C:\\Users\\demo\\Desktop\\one_off.jpg",
      format: "jpeg",
      bytes_written: 320_000,
    });
    await user.click(
      within(origDialog).getByRole("button", { name: /Save As/i }),
    );
    expect(await screen.findByText(/Exported copy as JPEG/i)).toBeInTheDocument();
    expect((await getConfig("windows")).output.format).toBe("png");

    setMockNextSaveAsResult(null);
    await user.click(
      within(origDialog).getByRole("button", { name: /Save As/i }),
    );
    expect(
      await screen.findByText(/Save As cancelled; no file created/i),
    ).toBeInTheDocument();
    await user.click(
      within(origDialog).getAllByRole("button", { name: /^Close$/i })[1],
    );

    // If the original file moves/disappears after listing, clicking Copy Original surfaces the
    // error and refreshes the row state to original_missing.
    markMockHistoryOriginalMissing("hist-01");
    await user.click(
      within(originalRow).getByRole("button", { name: /Copy Original/i }),
    );
    await waitFor(() => {
      expect(originalRow).toHaveAttribute("data-original-state", "original_missing");
    });
  });

  it("manages Windows OCR engine selection and on-demand PP-OCRv5 offline pack lifecycle", async () => {
    const user = userEvent.setup();
    window.history.replaceState(
      {},
      "",
      "/?theme=light&locale=en&platform=windows&tab=ocr-scroll",
    );
    render(<App />);

    expect(
      await screen.findByRole("heading", { level: 1, name: "OCR & Scroll" }),
    ).toBeInTheDocument();
    expect(screen.getByText("WinRT / PP-OCRv5")).toBeInTheDocument();
    expect(screen.getByText("Not Installed")).toBeInTheDocument();

    // Selecting PP-OCRv5 before downloading displays the graceful WinRT fallback hint.
    await user.click(screen.getByRole("radio", { name: "PP-OCRv5 (Enhanced)" }));
    expect(
      await screen.findByText(/fall back to Windows built-in WinRT until downloaded/i),
    ).toBeInTheDocument();
    expect((await getConfig("windows")).ocr.engine).toBe("ppocr_v5");

    // Downloading installs the offline pack, hides the fallback hint, and reveals Remove.
    await user.click(screen.getByRole("button", { name: /Download \(~36 MB\)/i }));
    expect(await screen.findByText(/Installed \(38\.9 MB\)/i)).toBeInTheDocument();
    expect(
      screen.queryByText(/fall back to Windows built-in WinRT until downloaded/i),
    ).not.toBeInTheDocument();

    // Removing returns the pack cleanly to Not Installed.
    await user.click(screen.getByRole("button", { name: "Remove" }));
    expect(await screen.findByText("Not Installed")).toBeInTheDocument();
  });
});
