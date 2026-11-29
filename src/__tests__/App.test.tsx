import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import App from "../App";
import { resetMockIpcState } from "../lib/ipc";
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
});
