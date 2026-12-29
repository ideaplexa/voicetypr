import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { invoke } from "@tauri-apps/api/core";
import { WhatsNewDialog } from "@/components/WhatsNewDialog";

const mock = vi.hoisted(() => ({
  settings: { current_model: "base.en" },
  remoteSelected: false,
  models: {} as Record<string, { downloaded: boolean }>,
  writing: { settings: { editing_commands: false }, loaded: true, load: vi.fn(), update: vi.fn() },
  updateSettings: vi.fn(async () => undefined),
}));
vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
vi.mock("@/contexts/SettingsContext", () => ({ useSettings: () => ({ settings: mock.settings, updateSettings: mock.updateSettings }) }));
vi.mock("@/contexts/ReadinessContext", () => ({ useReadiness: () => ({ remoteSelected: mock.remoteSelected }) }));
vi.mock("@/contexts/ModelManagementContext", () => ({ useModelManagementContext: () => ({ models: mock.models }) }));
vi.mock("@/state/writingSettings", () => ({ useWritingSettings: (select: (state: typeof mock.writing) => unknown) => select(mock.writing) }));

const actions = { onOpenTranscription: vi.fn(), onOpenCommandLine: vi.fn(), onOpenCapabilities: vi.fn() };
const onClose = vi.fn();
const show = () => render(<WhatsNewDialog version="2.5.0" actions={actions} onClose={onClose} />);
const click = (name: string | RegExp) => fireEvent.click(screen.getByRole("button", { name }));

beforeEach(() => {
  vi.clearAllMocks();
  vi.mocked(invoke).mockResolvedValue({ version: "2.5.0", body: "- Better dictation" });
  mock.settings = { current_model: "base.en" };
  mock.remoteSelected = false;
  mock.models = { "parakeet-ultra": { downloaded: false } };
  mock.writing.settings = { editing_commands: false };
});

describe("Try what's new", () => {
  it("is left out when the caller cannot navigate", () => {
    render(<WhatsNewDialog version="2.5.0" onClose={onClose} />);
    expect(screen.queryByText("Try what's new")).not.toBeInTheDocument();
  });

  it("turns voice editing on in place", () => {
    show();
    click("Turn on");
    expect(mock.writing.update).toHaveBeenCalledWith({ editing_commands: true });
    expect(onClose).not.toHaveBeenCalled();
  });

  it("shows voice editing that is already on", () => {
    mock.writing.settings = { editing_commands: true };
    show();
    expect(screen.getByText("On")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Turn on" })).not.toBeInTheDocument();
  });

  it("only opens Transcription for a model that is not downloaded", () => {
    show();
    click("Get the model");
    expect(onClose).toHaveBeenCalledOnce();
    expect(actions.onOpenTranscription).toHaveBeenCalledOnce();
    expect(mock.updateSettings).not.toHaveBeenCalled();
    expect(invoke).not.toHaveBeenCalledWith("download_model", expect.anything());
  });

  it("switches to a downloaded model, leaving another computer first", async () => {
    mock.models = { "parakeet-ultra": { downloaded: true } };
    mock.remoteSelected = true;
    show();
    click("Switch to it");
    await waitFor(() => expect(mock.updateSettings).toHaveBeenCalledWith({ current_model: "parakeet-ultra", current_model_engine: "parakeet" }));
    expect(invoke).toHaveBeenCalledWith("set_active_remote_server", { serverId: null });
    expect(actions.onOpenTranscription).toHaveBeenCalledOnce();
  });

  it("marks the current model Active", () => {
    mock.models = { "parakeet-ultra": { downloaded: true } };
    mock.settings = { current_model: "parakeet-ultra" };
    show();
    expect(screen.getByText("Active")).toBeInTheDocument();
  });

  it("leaves Parakeet Ultra out where it is not offered", () => {
    mock.models = {};
    show();
    expect(screen.queryByText("Parakeet Ultra")).not.toBeInTheDocument();
  });

  it.each([
    ["Set up", "onOpenCommandLine"],
    [/See everything Voicetypr can do/, "onOpenCapabilities"],
  ] as const)("closes before opening from %s", (name, action) => {
    show();
    click(name);
    expect(onClose).toHaveBeenCalledOnce();
    expect(actions[action]).toHaveBeenCalledOnce();
  });
});
