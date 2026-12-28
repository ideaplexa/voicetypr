import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { invoke } from "@tauri-apps/api/core";
import { ask } from "@tauri-apps/plugin-dialog";
import { SettingsTab } from "./SettingsTab";
import { createFixtures } from "@/ui-preview/fixtures";
import type { AppSettings } from "@/types";

const state = vi.hoisted(() => ({ settings: null as AppSettings | null }));
const platform = vi.hoisted(() => ({ isMacOS: true, isWindows: false, isLinux: false }));
const updateSettings = vi.hoisted(() => vi.fn().mockResolvedValue(undefined));

vi.mock("@/contexts/SettingsContext", () => ({
  useSettings: () => ({ settings: state.settings, updateSettings }),
}));
vi.mock("@/contexts/ReadinessContext", () => ({
  useReadiness: () => ({
    hasAccessibilityPermission: true,
    hasMicrophonePermission: true,
    isLoading: false,
    requestAccessibilityPermission: vi.fn(),
    requestMicrophonePermission: vi.fn(),
    checkAccessibilityPermission: vi.fn(),
    checkMicrophonePermission: vi.fn(),
  }),
}));
vi.mock("@/lib/platform", () => platform);
vi.mock("@/hooks/useTauriEvent", () => ({ useTauriEvent: vi.fn() }));
vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
vi.mock("@tauri-apps/api/app", () => ({ getVersion: vi.fn().mockResolvedValue("2.1.0") }));
vi.mock("@tauri-apps/plugin-dialog", () => ({ ask: vi.fn().mockResolvedValue(false) }));
const updateState = vi.hoisted(() => ({
  status: { checking: false, available: null as null | { version: string }, lastChecked: null, result: "idle", install: "idle", restartVersion: null as string | null },
}));
const restartNow = vi.hoisted(() => vi.fn());
const checkNow = vi.hoisted(() => vi.fn().mockResolvedValue(undefined));
const checkForUpdatesManually = vi.hoisted(() => vi.fn().mockResolvedValue(undefined));
vi.mock("@/services/updateService", () => ({
  updateService: {
    checkForUpdatesManually,
    getStatus: () => updateState.status,
    subscribe: () => () => {},
    checkNow,
    promptInstall: vi.fn(),
    restartNow,
    notifyChannelChanged: vi.fn(),
  },
}));

describe("Settings pane controls", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    platform.isMacOS = true;
    platform.isWindows = false;
    const fixtures = createFixtures({ platform: "macos", theme: "light", empty: false });
    state.settings = fixtures.get_settings as AppSettings;
    vi.mocked(invoke).mockImplementation((command: string) =>
      Promise.resolve(command === "set_autostart" ? true : fixtures[command]),
    );
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { writeText: vi.fn().mockResolvedValue(undefined) },
    });
  });

  it("disables the Updates Install button while installing and offers Restart once installed", async () => {
    updateState.status = { ...updateState.status, available: { version: "2.1.0-beta.6" }, install: "installing" };
    const view = render(<SettingsTab pane="general" onPaneChange={vi.fn()} />);
    expect(await screen.findByRole("button", { name: "Installing…" })).toBeDisabled();
    view.unmount();
    updateState.status = { ...updateState.status, available: null, install: "restart_pending", restartVersion: "2.1.0-beta.6" };
    render(<SettingsTab pane="general" onPaneChange={vi.fn()} />);
    fireEvent.click(await screen.findByRole("button", { name: "Restart" }));
    expect(restartNow).toHaveBeenCalledOnce();
    updateState.status = { checking: false, available: null, lastChecked: null, result: "idle", install: "idle", restartVersion: null };
  });

  it("renders General's appearance, startup, updates and backup as flat sections", async () => {
    render(<SettingsTab pane="general" onPaneChange={vi.fn()} />);
    expect(screen.getByText("Appearance")).toBeInTheDocument();
    expect(screen.getByText("Open at login")).toBeInTheDocument();
    expect(screen.getByRole("heading", { name: "Updates" })).toBeInTheDocument();
    expect(screen.getByRole("heading", { name: "Backup" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Export profile" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Import profile" })).toBeInTheDocument();
    expect(screen.queryByRole("heading", { name: "Privacy" })).not.toBeInTheDocument();
    expect(screen.queryByText("Menu bar icon")).not.toBeInTheDocument();
    screen.getByRole("button", { name: "Dark" }).focus();
    await userEvent.keyboard("{Enter}");
    await waitFor(() => expect(updateSettings).toHaveBeenCalledWith({ theme: "dark" }));
    fireEvent.click(screen.getByRole("switch", { name: "Open at login" }));
    await waitFor(() => expect(invoke).toHaveBeenCalledWith("set_autostart", { enabled: true }));
    expect(await screen.findByText("Voicetypr 2.1.0")).toBeInTheDocument();
    expect(await screen.findByText("Update channel")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("switch", { name: "Check for updates automatically" }));
    await waitFor(() =>
      expect(updateSettings).toHaveBeenCalledWith({ check_updates_automatically: true }),
    );
    await userEvent.click(screen.getByRole("button", { name: "Check now" }));
    expect(checkForUpdatesManually).toHaveBeenCalledOnce();
    expect(checkNow).not.toHaveBeenCalled();
  });

  it("shows automatic updates off and disabled, with no manual check, under Local-only", async () => {
    const fixtures = createFixtures({ platform: "macos", theme: "light", empty: false });
    vi.mocked(invoke).mockImplementation((command: string) =>
      Promise.resolve(
        command === "get_enterprise_policy" ? { local_only: true, disable_auto_update: true } : fixtures[command],
      ),
    );
    state.settings = { ...state.settings!, check_updates_automatically: true };
    render(<SettingsTab pane="general" onPaneChange={vi.fn()} />);
    const toggle = await screen.findByRole("switch", { name: "Check for updates automatically" });
    await waitFor(() => expect(toggle).not.toBeChecked());
    expect(toggle).toHaveAttribute("aria-disabled", "true");
    expect(screen.getByRole("button", { name: "Check now" })).toBeDisabled();
    expect(screen.getAllByText("Off in Local-only").length).toBeGreaterThan(0);
  });

  it("renders app shortcut actions without the dictation shortcut", async () => {
    render(<SettingsTab pane="shortcuts" onPaneChange={vi.fn()} />);
    expect(await screen.findByText("Cancel dictation")).toBeInTheDocument();
    expect(screen.getByText("Copy last transcript")).toBeInTheDocument();
    expect(screen.queryByText("Dictation shortcut")).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Manage in Recording" })).not.toBeInTheDocument();
  });

  it("keeps the one privacy switch in Privacy & storage and persists analytics consent", async () => {
    render(<SettingsTab pane="storage" onPaneChange={vi.fn()} />);
    const analytics = await screen.findByRole("switch", { name: "Share anonymous crash reports and usage numbers" });
    expect(screen.getByText(/Never your words, audio or app content/)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "What's shared" })).toBeInTheDocument();
    fireEvent.click(analytics);
    await waitFor(() =>
      expect(invoke).toHaveBeenCalledWith("set_telemetry_consent", { enabled: false }),
    );
  });

  it("renders Storage's existing retention and folder actions", async () => {
    render(<SettingsTab pane="storage" onPaneChange={vi.fn()} />);
    expect(screen.getByText("Keep history")).toBeInTheDocument();
    expect(screen.getByText("Keep audio recordings")).toBeInTheDocument();
    expect(await screen.findByText("/Users/demo/Recordings")).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Open folder" }));
    expect(invoke).toHaveBeenCalledWith("open_recordings_folder");
    expect(screen.queryByText("Transcription models")).not.toBeInTheDocument();
  });

  it("renders Network sharing's address, password, firewall and device status", async () => {
    render(<SettingsTab pane="network" onPaneChange={vi.fn()} />);
    expect(
      await screen.findByRole("button", { name: "Copy address 192.168.1.20:4894" }),
    ).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Change" }));
    expect(screen.getByLabelText("Password (Optional)")).toBeInTheDocument();
    expect(screen.queryByText("Firewall")).not.toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Connection details" }));
    expect(screen.getByText("Firewall")).toBeInTheDocument();
    expect(screen.getByText("Connected devices")).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Copy address 192.168.1.20:4894" }));
    expect(navigator.clipboard.writeText).toHaveBeenCalled();
  });

  it("keeps Network sharing's password and toggle command flows", async () => {
    render(<SettingsTab pane="network" onPaneChange={vi.fn()} />);
    const toggle = await screen.findByRole("switch", { name: "Share this Mac" });
    await userEvent.click(screen.getByRole("button", { name: "Change" }));
    fireEvent.change(screen.getByLabelText("Password (Optional)"), {
      target: { value: "new-passphrase" },
    });
    await userEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() =>
      expect(invoke).toHaveBeenCalledWith(
        "start_sharing",
        expect.objectContaining({ password: "new-passphrase" }),
      ),
    );
    await userEvent.click(toggle);
    await waitFor(() => expect(invoke).toHaveBeenCalledWith("stop_sharing"));
  });

  it("discards a cancelled password before sharing is toggled off and on", async () => {
    const fixtures = createFixtures({ platform: "macos", theme: "light", empty: false });
    let sharingEnabled = true;
    vi.mocked(invoke).mockImplementation((command: string) => {
      if (command === "stop_sharing") sharingEnabled = false;
      if (command === "start_sharing") sharingEnabled = true;
      if (command === "get_sharing_status")
        return Promise.resolve({
          ...(fixtures.get_sharing_status as Record<string, unknown>),
          enabled: sharingEnabled,
        });
      return Promise.resolve(fixtures[command]);
    });
    render(<SettingsTab pane="network" onPaneChange={vi.fn()} />);
    const toggle = await screen.findByRole("switch", { name: "Share this Mac" });
    await userEvent.click(screen.getByRole("button", { name: "Change" }));
    fireEvent.change(screen.getByLabelText("Password (Optional)"), {
      target: { value: "cancelled-secret" },
    });
    await userEvent.click(screen.getByRole("button", { name: "Cancel" }));
    await userEvent.click(toggle);
    await waitFor(() => expect(invoke).toHaveBeenCalledWith("stop_sharing"));
    await userEvent.click(toggle);
    await waitFor(() => expect(invoke).toHaveBeenCalledWith("start_sharing", expect.anything()));
    expect(
      vi.mocked(invoke).mock.calls.filter(([command]) => command === "start_sharing"),
    ).not.toEqual(
      expect.arrayContaining([
        ["start_sharing", expect.objectContaining({ password: "cancelled-secret" })],
      ]),
    );
  });

  it("gives every switch in each Settings pane an accessible name", async () => {
    for (const pane of [
      "general",
      "shortcuts",
      "storage",
      "network",
      "agent",
      "advanced",
    ] as const) {
      const view = render(<SettingsTab pane={pane} onPaneChange={vi.fn()} />);
      if (pane === "network") await screen.findByRole("switch", { name: "Share this Mac" });
      for (const control of screen.queryAllByRole("switch")) {
        expect(control).toHaveAccessibleName();
      }
      view.unmount();
    }
  });

  it("renders CLI status and repair from the existing commands", async () => {
    render(<SettingsTab pane="agent" onPaneChange={vi.fn()} />);
    expect(await screen.findByText("Installed and working")).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Repair" }));
    expect(invoke).toHaveBeenCalledWith("repair_cli_tool");
    expect(screen.getByRole("button", { name: "Copy agent prompt" })).toBeInTheDocument();
  });

  it("shows the Windows microphone privacy row and reset confirmation", async () => {
    platform.isMacOS = false;
    platform.isWindows = true;
    render(<SettingsTab pane="advanced" onPaneChange={vi.fn()} />);
    expect(
      screen.getByText("Windows Settings → Privacy → Microphone must allow desktop apps."),
    ).toBeInTheDocument();
    expect(screen.queryByText("Accessibility")).not.toBeInTheDocument();
    expect(screen.queryByText("Input monitoring")).not.toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Erase…" }));
    expect(ask).toHaveBeenCalledWith(
      expect.stringContaining("Your license and API keys are kept"),
      expect.objectContaining({ title: "Erase app data" }),
    );
  });
});
