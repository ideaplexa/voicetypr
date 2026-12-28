import { render, screen, waitFor, fireEvent } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { AgentCliSection } from "../AgentCliSection";

const mockInvoke = vi.fn();
const writeTextMock = vi.fn().mockResolvedValue(undefined);

vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => mockInvoke(...args),
}));

const settingsMock = vi.hoisted(() => ({
  updateSettings: vi.fn().mockResolvedValue(undefined),
}));
vi.mock("@/contexts/SettingsContext", () => ({
  useSettings: () => ({ settings: {}, updateSettings: settingsMock.updateSettings }),
}));

vi.mock("sonner", () => ({
  toast: {
    success: vi.fn(),
    error: vi.fn(),
    warning: vi.fn(),
  },
}));

describe("AgentCliSection", () => {
  const healthyStatus = {
    installed: true,
    manageable: true,
    path: "/usr/local/bin/voicetypr",
    app_version: "2.0.5",
    command_version: "2.0.5",
    compatible: true,
    detail: null,
  };

  beforeEach(() => {
    vi.clearAllMocks();
    mockInvoke.mockReset();
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { writeText: writeTextMock },
    });
    writeTextMock.mockClear();
  });

  it("keeps script and agent access off until their switches are turned on", async () => {
    mockInvoke.mockResolvedValue(healthyStatus);
    render(<AgentCliSection />);

    for (const [name, patch] of [
      ["Let scripts start dictation", { allow_cli_dictation: true }],
      ["Let agents read my last recording", { allow_agent_audio_access: true }],
    ] as const) {
      const toggle = screen.getByRole("switch", { name });
      expect(toggle).not.toBeChecked();
      fireEvent.click(toggle);
      expect(settingsMock.updateSettings).toHaveBeenLastCalledWith(patch);
    }
    expect(await screen.findByText("Installed and working")).toBeInTheDocument();
  });

  it("installs a missing managed command", async () => {
    const missingStatus = {
      ...healthyStatus,
      installed: false,
      path: null,
      command_version: null,
      compatible: false,
    };
    mockInvoke.mockResolvedValueOnce(missingStatus).mockResolvedValueOnce(healthyStatus);

    render(<AgentCliSection />);

    const installButton = await screen.findByRole("button", { name: /^install$/i });
    fireEvent.click(installButton);

    await waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith("install_cli_tool");
    });
    expect(await screen.findByText("Installed and working")).toBeInTheDocument();
  });

  it("repairs an installed command that targets another app version", async () => {
    mockInvoke
      .mockResolvedValueOnce({
        ...healthyStatus,
        command_version: null,
        compatible: false,
        detail: "The command points to a different Voicetypr installation.",
      })
      .mockResolvedValueOnce(healthyStatus);

    render(<AgentCliSection />);

    fireEvent.click(await screen.findByRole("button", { name: /^update$/i }));

    await waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith("repair_cli_tool");
    });
    expect(await screen.findByText("Installed and working")).toBeInTheDocument();
  });

  it("offers repair and removal for a healthy installed command", async () => {
    mockInvoke.mockResolvedValueOnce(healthyStatus).mockResolvedValueOnce({
      ...healthyStatus,
      installed: false,
      path: null,
      command_version: null,
      compatible: false,
    });

    render(<AgentCliSection />);

    expect(await screen.findByRole("button", { name: /^repair$/i })).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: /^remove$/i }));

    await waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith("uninstall_cli_tool");
    });
    expect((await screen.findAllByText("Not installed")).length).toBeGreaterThan(0);
  });

  it("shows an unmanaged conflict without destructive actions", async () => {
    mockInvoke.mockResolvedValue({
      ...healthyStatus,
      manageable: false,
      command_version: null,
      compatible: false,
      detail: "Another command already uses this path. Voicetypr will not overwrite it.",
    });

    render(<AgentCliSection />);

    expect(await screen.findByText(/another command already uses this path/i)).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /^install$/i })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /^remove$/i })).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: /copy agent prompt/i })).toBeInTheDocument();
  });

  it("copies a reusable prompt for terminal-capable agents", async () => {
    mockInvoke.mockResolvedValue(healthyStatus);
    render(<AgentCliSection />);

    fireEvent.click(await screen.findByRole("button", { name: /copy agent prompt/i }));

    expect(writeTextMock).toHaveBeenCalledWith(
      expect.stringContaining("voicetypr transcribe --file <file> --json"),
    );
    expect(screen.getByText(/Copy a short prompt that teaches your agent/)).toBeInTheDocument();
  });

  it("does not describe an uninstalled command as installed when the backend reports a placeholder path", async () => {
    mockInvoke.mockResolvedValue({
      ...healthyStatus,
      installed: false,
      path: "voicetypr",
      command_version: null,
      compatible: false,
    });

    render(<AgentCliSection />);

    expect((await screen.findAllByText("Not installed")).length).toBeGreaterThan(0);
    expect(screen.queryByText(/Installed at voicetypr/)).not.toBeInTheDocument();
    expect(screen.queryByText(/needs repair/)).not.toBeInTheDocument();
  });
});
