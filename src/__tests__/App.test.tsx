import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import App from "../App";
import { getConfig, resetMockIpcState, setMockOccupiedHotkeys } from "../lib/ipc";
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
    unmountAvail();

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
});
