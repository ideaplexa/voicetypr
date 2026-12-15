import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { AppSettings } from "@/types";
import type { ShortcutBinding } from "@/types/shortcuts";
import { CaptureControlsCard } from "./CaptureControlsCard";

const refreshSettings = vi.fn().mockResolvedValue(undefined);
const settings = { hotkey: "", recording_mode: "push_to_talk" } as AppSettings;
vi.mock("@/contexts/SettingsContext", () => ({
  useSettings: () => ({ settings, refreshSettings, updateSettings: vi.fn() }),
}));
vi.mock("@/contexts/ReadinessContext", () => ({ useCanAutoInsert: () => true }));
vi.mock("@/lib/platform", () => ({ isMacOS: false, isWindows: true }));
vi.mock("@/components/MicrophoneSelection", () => ({ MicrophoneSelection: () => <div /> }));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn().mockResolvedValue(() => undefined) }));
vi.mock("sonner", () => ({ toast: { success: vi.fn(), error: vi.fn() } }));
const invoke = vi.fn<(command: string, args?: unknown) => Promise<unknown>>();
vi.mock("@tauri-apps/api/core", () => ({
  invoke: (command: string, args?: unknown) => invoke(command, args),
}));

const message = "Windows can miss a single key tap. Use Ctrl + Space or another two-key shortcut.";
const savedLoneModifier: ShortcutBinding = {
  id: "onboarding-primary-hold",
  action: "hold_to_record",
  shortcut: "",
  trigger: "hold",
  enabled: true,
  allow_risky_combo: false,
  trigger_kind: "modifier_hold",
  modifier: { modifier: "alt", side: "right" },
};

beforeEach(() => {
  localStorage.clear();
  vi.clearAllMocks();
  invoke.mockImplementation(async (command) => {
    if (command === "get_effective_primary_shortcut") {
      return { binding: savedLoneModifier, hotkey: null, mode: "hold" };
    }
    if (command === "check_recording_shortcut") {
      return { ok: false, reason: "lone_modifier_unreliable", message, suggested: "Control+Space" };
    }
    if (command === "get_current_recording_state") return { state: "idle" };
    return undefined;
  });
});

describe("saved Windows lone-modifier recording shortcut", () => {
  it("keeps the saved shortcut and tells the user why, with the default as the one action", async () => {
    render(<CaptureControlsCard />);

    expect(await screen.findByText(message)).toBeInTheDocument();
    expect(invoke).toHaveBeenCalledWith("check_recording_shortcut", {
      shortcut: { kind: "lone_modifier", modifier: "alt", side: "right", gesture: "hold" },
    });
    expect(screen.getByLabelText("Current shortcut: Hold Right Alt to talk")).toBeInTheDocument();
    expect(invoke).not.toHaveBeenCalledWith("set_primary_recording_shortcut", expect.anything());

    fireEvent.click(screen.getByRole("button", { name: "Use Ctrl + Space" }));
    await waitFor(() =>
      expect(invoke).toHaveBeenCalledWith("set_primary_recording_shortcut", {
        request: { kind: "combo", value: "Control+Space", mode: "hold" },
      }),
    );
  });

  it("stays dismissed once the user dismisses it", async () => {
    const { unmount } = render(<CaptureControlsCard />);
    await screen.findByText(message);

    act(() => fireEvent.click(screen.getByRole("button", { name: "Dismiss" })));
    expect(screen.queryByText(message)).not.toBeInTheDocument();
    unmount();

    const checks = () => invoke.mock.calls.filter(([command]) => command === "check_recording_shortcut");
    const before = checks().length;
    let answered = 0;
    invoke.mockImplementation(async (command) => {
      if (command === "get_effective_primary_shortcut") {
        return { binding: savedLoneModifier, hotkey: null, mode: "hold" };
      }
      if (command === "check_recording_shortcut") {
        answered += 1;
        return { ok: false, reason: "lone_modifier_unreliable", message, suggested: "Control+Space" };
      }
      return undefined;
    });
    render(<CaptureControlsCard />);
    await waitFor(() => expect(checks().length).toBeGreaterThan(before));
    await waitFor(() => expect(answered).toBeGreaterThan(0));
    await act(async () => undefined);
    expect(screen.queryByText(message)).not.toBeInTheDocument();
  });

  it("explains again instead of failing when the user tries to switch mode", async () => {
    render(<CaptureControlsCard />);
    await screen.findByText(message);
    act(() => fireEvent.click(screen.getByRole("button", { name: "Dismiss" })));

    fireEvent.click(screen.getByRole("button", { name: "Press to start / stop" }));
    expect(await screen.findByText(message)).toBeInTheDocument();
    expect(invoke).not.toHaveBeenCalledWith("set_primary_recording_shortcut", expect.anything());
  });
});
