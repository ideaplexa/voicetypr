import { useState } from "react";
import type { SourceFilter } from "../models/types";
import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { ask } from "@tauri-apps/plugin-dialog";
import { toast } from "sonner";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { ModelsSection } from "../ModelsSection";
import type { CloudModelInfo, LocalModelInfo } from "@/types";

const updateSettings = vi.fn();
const refreshSettings = vi.fn();

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn(), emit: vi.fn() }));
vi.mock("@tauri-apps/plugin-dialog", () => ({ ask: vi.fn() }));
vi.mock("sonner", () => ({ toast: { success: vi.fn(), error: vi.fn(), warning: vi.fn() } }));
vi.mock("@/contexts/SettingsContext", () => ({
  useSettings: () => ({
    settings: {
      current_model: "openai",
      current_model_engine: "openai",
      speech_language: "en",
    },
    updateSettings,
    refreshSettings,
  }),
}));

const openai: CloudModelInfo = {
  name: "openai",
  display_name: "OpenAI",
  size: 0,
  url: "",
  sha256: "",
  downloaded: true,
  speed_score: 7,
  accuracy_score: 9,
  recommended: false,
  engine: "openai",
  kind: "cloud",
  requires_setup: false,
  underlying_model: "gpt-transcribe",
  available_models: [{ id: "gpt-transcribe", display_name: "GPT Transcribe" }],
};

const groq: CloudModelInfo = {
  name: "groq",
  display_name: "Groq",
  size: 0,
  url: "",
  sha256: "",
  downloaded: true,
  speed_score: 9,
  accuracy_score: 8,
  recommended: false,
  engine: "groq",
  kind: "cloud",
  requires_setup: false,
  underlying_model: "whisper-large-v3-turbo",
  available_models: [
    { id: "whisper-large-v3-turbo", display_name: "Whisper Large v3 Turbo" },
    { id: "whisper-large-v3", display_name: "Whisper Large v3" },
  ],
};

const soniox: CloudModelInfo = {
  name: "soniox",
  display_name: "Soniox",
  size: 0,
  url: "",
  sha256: "",
  downloaded: true,
  speed_score: 8,
  accuracy_score: 9,
  recommended: true,
  engine: "soniox",
  kind: "cloud",
  requires_setup: false,
  underlying_model: "stt-async-v6",
  available_models: [{ id: "stt-async-v6", display_name: "Soniox v6" }],
};

const whisper: LocalModelInfo = {
  name: "tiny",
  display_name: "Whisper Tiny",
  engine: "whisper",
  kind: "local",
  recommended: false,
  downloaded: true,
  requires_setup: false,
  size: 0,
  url: "",
  sha256: "",
  speed_score: 9,
  accuracy_score: 5,
};

function ControlledSources({
  currentModel,
  initialFilter,
}: {
  currentModel: string;
  initialFilter?: SourceFilter;
}) {
  const [filter, setFilter] = useState<SourceFilter | undefined>(initialFilter);
  return (
    <ModelsSection
      models={[
        ["tiny", whisper],
        ["openai", openai],
        ["soniox", soniox],
      ]}
      currentModel={currentModel}
      sourceFilter={filter}
      onSourceFilterChange={setFilter}
      downloadProgress={{}}
      verifyingModels={new Set()}
      onDownload={vi.fn()}
      onDelete={vi.fn()}
      onCancelDownload={vi.fn()}
      onSelect={vi.fn()}
      refreshModels={vi.fn().mockResolvedValue(undefined)}
    />
  );
}

function renderModels(overrides: Partial<Parameters<typeof ModelsSection>[0]> = {}) {
  const props: Parameters<typeof ModelsSection>[0] = {
    models: [
      ["openai", openai],
      ["soniox", soniox],
    ],
    downloadProgress: {},
    verifyingModels: new Set(),
    currentModel: "openai",
    onDownload: vi.fn(),
    onDelete: vi.fn(),
    onCancelDownload: vi.fn(),
    onSelect: vi.fn(),
    refreshModels: vi.fn().mockResolvedValue(undefined),
    ...overrides,
  };

  const view = render(<ModelsSection {...props} />);
  return { ...props, rerender: view.rerender };
}

describe("Transcription source cards", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    vi.mocked(listen).mockResolvedValue(vi.fn());
    vi.mocked(invoke).mockImplementation((command) => {
      if (command === "list_remote_servers" || command === "discover_remote_servers")
        return Promise.resolve([]);
      if (command === "get_active_remote_server") return Promise.resolve(null);
      return Promise.resolve(undefined);
    });
  });

  it("requires a saved choice before restoring the same provider after a network settings error", async () => {
    const user = userEvent.setup();
    let required = true;
    vi.mocked(invoke).mockImplementation(async (command) => {
      if (command === "source_choice_required") return required;
      if (command === "list_remote_servers" || command === "discover_remote_servers") return [];
      return null;
    });
    const onSelect = vi.fn().mockRejectedValueOnce("Not saved").mockImplementation(async () => {
      required = false;
    });
    renderModels({ onSelect });
    await screen.findByText(/Choose a model for this session/);
    const radio = screen.getByRole("radio", { name: "Use OpenAI" });
    expect(screen.queryByText(/In use/)).not.toBeInTheDocument();
    expect(radio).toHaveAttribute("aria-checked", "false");
    await user.click(radio);
    await screen.findByText("Not saved");
    expect(radio).toHaveAttribute("aria-checked", "false");
    await user.click(radio);
    await screen.findByText("In use: GPT Transcribe · Cloud");
    expect(onSelect).toHaveBeenLastCalledWith("openai");
    expect(radio).toHaveAttribute("aria-checked", "true");
  });

  it("starts on the active Cloud family and switches visible lists without selecting an engine", async () => {
    const user = userEvent.setup();
    const props = renderModels();
    expect(screen.getByRole("button", { name: "Cloud" })).toHaveAttribute("aria-pressed", "true");
    expect(screen.getByText("Soniox v6")).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Another computer" }));
    expect(screen.getByRole("button", { name: "Another computer" })).toHaveAttribute("aria-pressed", "true");
    expect(await screen.findByText("No other computers yet")).toBeInTheDocument();
    expect(screen.queryByText("Soniox v6")).not.toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "This Mac" }));
    expect(screen.getByRole("button", { name: "This Mac" })).toHaveAttribute("aria-pressed", "true");
    await user.click(screen.getByRole("button", { name: "Cloud" }));
    expect(screen.getByRole("radio", { name: "Use OpenAI" })).toHaveAttribute("aria-checked", "true");
    expect(props.onSelect).not.toHaveBeenCalled();
  });

  it("keeps the active source visible and marks only its family while browsing", async () => {
    const user = userEvent.setup();
    renderModels();
    expect(screen.getByText("In use: GPT Transcribe · Cloud")).toBeInTheDocument();
    const cloudCard = screen.getByRole("button", { name: "Cloud" });
    expect(cloudCard.querySelector(".bg-sage")).not.toBeNull();
    await user.click(screen.getByRole("button", { name: "This Mac" }));
    expect(screen.getByText("In use: GPT Transcribe · Cloud")).toBeInTheDocument();
    const localCard = screen.getByRole("button", { name: "This Mac" });
    expect(localCard).toHaveAttribute("aria-pressed", "true");
    expect(localCard.querySelector(".bg-sage")).toBeNull();
    expect(cloudCard).toHaveAttribute("aria-pressed", "false");
    expect(cloudCard.querySelector(".bg-sage")).not.toBeNull();
  });

  it("moves through provider radios with arrows and keeps actions in the tab order", async () => {
    const user = userEvent.setup();
    const props = renderModels();
    const openaiRadio = screen.getByRole("radio", { name: "Use OpenAI" });
    const sonioxRadio = screen.getByRole("radio", { name: "Use Soniox" });
    expect(openaiRadio).toHaveAttribute("tabindex", "0");
    expect(sonioxRadio).toHaveAttribute("tabindex", "-1");
    openaiRadio.focus();
    await user.keyboard("{ArrowDown}");
    expect(sonioxRadio).toHaveFocus();
    await waitFor(() => expect(props.onSelect).toHaveBeenCalledWith("soniox"));
    expect(screen.getByRole("button", { name: "OpenAI options" })).not.toHaveAttribute("tabindex", "-1");
    expect(screen.getByRole("button", { name: "Soniox options" })).not.toHaveAttribute("tabindex", "-1");
  });

  it("moves through downloaded local models while keeping Download independently focusable", async () => {
    const user = userEvent.setup();
    const other = { ...whisper, name: "base", display_name: "Whisper Base" };
    const unavailable = { ...whisper, name: "small", display_name: "Whisper Small", downloaded: false };
    const props = renderModels({
      models: [["tiny", whisper], ["base", other], ["small", unavailable]],
      currentModel: "tiny",
      sourceFilter: "local",
    });
    const tiny = screen.getByRole("radio", { name: "Use Whisper Tiny" });
    const base = screen.getByRole("radio", { name: "Use Whisper Base" });
    expect(tiny).toHaveAttribute("tabindex", "0");
    expect(base).toHaveAttribute("tabindex", "-1");
    tiny.focus();
    await user.keyboard("{ArrowDown}");
    expect(base).toHaveFocus();
    await waitFor(() => expect(props.onSelect).toHaveBeenCalledWith("base"));
    await user.click(screen.getByRole("button", { name: /All models/ }));
    expect(screen.getByRole("button", { name: "Download" })).not.toHaveAttribute("tabindex", "-1");
  });

  it("keeps the old model and says why when a model switch is not saved", async () => {
    const user = userEvent.setup();
    const other = { ...whisper, name: "base", display_name: "Whisper Base" };
    renderModels({
      models: [["tiny", whisper], ["base", other]],
      currentModel: "tiny",
      sourceFilter: "local",
      onSelect: vi.fn().mockRejectedValue("Shortcut 'Ctrl+Alt+F9' duplicates the primary recording hotkey"),
    });
    await user.click(screen.getByRole("radio", { name: "Use Whisper Base" }));
    const problem = await screen.findByRole("alert");
    expect(problem).toHaveTextContent("Couldn't switch to Whisper Base");
    expect(problem).toHaveTextContent("duplicates the primary recording hotkey");
    expect(screen.getByRole("radio", { name: "Use Whisper Tiny" })).toHaveAttribute("aria-checked", "true");
    expect(screen.getByRole("radio", { name: "Use Whisper Base" })).toHaveAttribute("aria-checked", "false");
    expect(screen.getByText(/In use: Whisper Tiny/)).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Got it" }));
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  });

  it("gives every Transcription switch and select an accessible name", () => {
    renderModels();
    for (const control of [...screen.queryAllByRole("switch"), ...screen.queryAllByRole("combobox")]) {
      expect(control, control.outerHTML).toHaveAccessibleName();
    }
  });

  it("preserves a controlled Cloud destination with a local active model without render-phase parent updates", () => {
    const errorSpy = vi.spyOn(console, "error");
    try {
      render(<ControlledSources currentModel="tiny" initialFilter="cloud" />);
      expect(screen.getByRole("button", { name: "Cloud" })).toHaveAttribute("aria-pressed", "true");
      expect(screen.getByText("Soniox v6")).toBeInTheDocument();
      expect(errorSpy.mock.calls.flat().some((arg) => typeof arg === "string" && arg.includes("Cannot update a component"))).toBe(false);
    } finally {
      errorSpy.mockRestore();
    }
  });

  it("keeps an inactive Cloud group controlled through selection, external change, and failed selection", async () => {
    const user = userEvent.setup();
    const props = renderModels({ currentModel: "tiny", sourceFilter: "cloud" });
    const openaiRadio = screen.getByRole("radio", { name: "Use OpenAI" });
    const sonioxRadio = screen.getByRole("radio", { name: "Use Soniox" });
    expect(openaiRadio).toHaveAttribute("aria-checked", "false");
    await user.click(openaiRadio);
    await waitFor(() => expect(props.onSelect).toHaveBeenCalledWith("openai"));
    props.rerender(<ModelsSection {...props} currentModel="openai" />);
    expect(openaiRadio).toHaveAttribute("aria-checked", "true");
    props.rerender(<ModelsSection {...props} currentModel="soniox" />);
    expect(openaiRadio).toHaveAttribute("aria-checked", "false");
    expect(sonioxRadio).toHaveAttribute("aria-checked", "true");
    await user.click(openaiRadio);
    await waitFor(() => expect(props.onSelect).toHaveBeenCalledTimes(2));
    // A failed parent update leaves currentModel on Soniox and restores its checked state.
    props.rerender(<ModelsSection {...props} currentModel="soniox" />);
    expect(openaiRadio).toHaveAttribute("aria-checked", "false");
    expect(sonioxRadio).toHaveAttribute("aria-checked", "true");
  });

  it("keeps an inactive Local group controlled after a failed selection", async () => {
    const user = userEvent.setup();
    const props = renderModels({ models: [["tiny", whisper]], currentModel: "openai", sourceFilter: "local" });
    const radio = screen.getByRole("radio", { name: "Use Whisper Tiny" });
    expect(radio).toHaveAttribute("aria-checked", "false");
    await user.click(radio);
    await waitFor(() => expect(props.onSelect).toHaveBeenCalledWith("tiny"));
    props.rerender(<ModelsSection {...props} currentModel="openai" />);
    expect(radio).toHaveAttribute("aria-checked", "false");
    props.rerender(<ModelsSection {...props} currentModel="tiny" />);
    expect(radio).toHaveAttribute("aria-checked", "true");
  });

  it("follows a later engine-family change, but preserves browsing within the same family", async () => {
    const user = userEvent.setup();
    const { rerender } = render(<ControlledSources currentModel="tiny" />);
    await user.click(screen.getByRole("button", { name: "Another computer" }));
    expect(screen.getByRole("button", { name: "Another computer" })).toHaveAttribute("aria-pressed", "true");
    rerender(<ControlledSources currentModel="openai" />);
    await waitFor(() =>
      expect(screen.getByRole("button", { name: "Cloud" })).toHaveAttribute("aria-pressed", "true"),
    );
    await user.click(screen.getByRole("button", { name: "Another computer" }));
    rerender(<ControlledSources currentModel="soniox" />);
    expect(screen.getByRole("button", { name: "Another computer" })).toHaveAttribute("aria-pressed", "true");
    expect(screen.getByText("No other computers yet")).toBeInTheDocument();
    rerender(<ControlledSources currentModel="tiny" />);
    await waitFor(() => expect(screen.getByRole("button", { name: "This Mac" })).toHaveAttribute("aria-pressed", "true"));
  });

  it("groups providers by saved key and hides the model picker until there is one", () => {
    renderModels({
      models: [
        ["openai", openai],
        ["soniox", soniox],
        ["groq", { ...groq, requires_setup: true }],
      ],
    });
    const connected = screen.getByRole("group", { name: "Connected" });
    const add = screen.getByRole("group", { name: "Add a provider" });
    expect(within(connected).getByText("GPT Transcribe")).toBeInTheDocument();
    expect(within(connected).getByText("Soniox v6")).toBeInTheDocument();
    expect(within(connected).getByText("Batch")).toBeInTheDocument();
    expect(within(connected).getByText("Realtime")).toBeInTheDocument();
    expect(within(connected).queryByRole("button", { name: "Add key" })).not.toBeInTheDocument();
    expect(within(add).getByRole("button", { name: "Add key" })).toBeInTheDocument();
    expect(within(add).queryByRole("radio")).not.toBeInTheDocument();
    expect(screen.queryByRole("combobox", { name: /transcription model/ })).not.toBeInTheDocument();
  });

  it("offers a model picker only to a connected provider with choices", () => {
    renderModels({ models: [["openai", openai], ["groq", groq]] });
    expect(screen.getByRole("combobox", { name: "Groq transcription model" })).toBeInTheDocument();
    expect(screen.queryByRole("combobox", { name: "OpenAI transcription model" })).not.toBeInTheDocument();
  });

  it("replaces a key from the row menu by keyboard without switching the source", async () => {
    const user = userEvent.setup();
    const props = renderModels();
    screen.getByRole("button", { name: "Soniox options" }).focus();
    await user.keyboard("{Enter}");
    const replace = await screen.findByRole("menuitem", { name: "Replace key" });
    await waitFor(() => expect(replace).toHaveFocus());
    await user.keyboard("{ArrowDown}");
    expect(screen.getByRole("menuitem", { name: "Remove key" })).toHaveFocus();
    await user.keyboard("{ArrowUp}{Enter}");
    expect(await screen.findByRole("button", { name: "Update API Key" })).toBeInTheDocument();
    expect(props.onSelect).not.toHaveBeenCalled();
  });

  it("selects a downloaded local model through its radio", async () => {
    const user = userEvent.setup();
    const props = renderModels({
      models: [["tiny", whisper]],
      currentModel: "openai",
      sourceFilter: "local",
    });
    await user.click(screen.getByRole("radio", { name: "Use Whisper Tiny" }));
    await waitFor(() => expect(props.onSelect).toHaveBeenCalledWith("tiny"));
    expect(invoke).toHaveBeenCalledWith("set_active_remote_server", { serverId: null });
  });

  it("starts and cancels a model download", async () => {
    const user = userEvent.setup();
    const unavailable = {
      ...whisper,
      name: "small",
      display_name: "Whisper Small",
      downloaded: false,
    };
    const props = renderModels({
      models: [["small", unavailable]],
      currentModel: "openai",
      sourceFilter: "local",
    });
    await user.click(screen.getByRole("button", { name: "Download" }));
    expect(props.onDownload).toHaveBeenCalledWith("small");
    props.rerender(<ModelsSection {...props} downloadProgress={{ small: 42 }} />);
    expect(screen.getByText(/42%/)).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Cancel Whisper Small download" }));
    expect(props.onCancelDownload).toHaveBeenCalledWith("small");
    props.rerender(<ModelsSection {...props} downloadProgress={{}} />);
  });

  it("saves a chosen model without switching what transcribes", async () => {
    const user = userEvent.setup();
    const props = renderModels({
      models: [
        ["openai", openai],
        ["groq", groq],
      ],
    });
    await user.click(screen.getByRole("combobox", { name: "Groq transcription model" }));
    await user.click(await screen.findByRole("option", { name: "Whisper Large v3" }));
    await waitFor(() =>
      expect(invoke).toHaveBeenCalledWith("set_cloud_stt_model", {
        providerId: "groq",
        modelId: "whisper-large-v3",
      }),
    );
    await waitFor(() => expect(props.refreshModels).toHaveBeenCalled());
    expect(props.onSelect).not.toHaveBeenCalled();
    expect(invoke).not.toHaveBeenCalledWith("set_active_remote_server", expect.anything());

    await user.click(screen.getByRole("radio", { name: "Use Groq" }));
    await waitFor(() => expect(props.onSelect).toHaveBeenCalledWith("groq"));
  });

  it("saves a new provider's key without switching to it, and offers to", async () => {
    const user = userEvent.setup();
    const props = renderModels({
      models: [["openai", openai], ["soniox", { ...soniox, requires_setup: true }]],
    });
    await user.click(screen.getByRole("button", { name: "Add key" }));
    await user.type(screen.getByLabelText("API Key"), "a-key");
    await user.click(screen.getByRole("button", { name: "Save API Key" }));

    await waitFor(() => expect(toast.success).toHaveBeenCalledWith("Soniox key saved", expect.anything()));
    expect(props.onSelect).not.toHaveBeenCalled();
    const [[, saved]] = vi.mocked(toast.success).mock.calls;
    const options = saved as unknown as {
      action: { label: string; onClick: () => void };
    };
    expect(options.action.label).toBe("Use Soniox");
    options.action.onClick();
    await waitFor(() => expect(props.onSelect).toHaveBeenCalledWith("soniox"));
  });

  it("asks before removing the key of the provider in use", async () => {
    const user = userEvent.setup();
    vi.mocked(ask).mockResolvedValueOnce(false).mockResolvedValueOnce(true);
    renderModels({ models: [["openai", openai]] });
    const removed = () => vi.mocked(invoke).mock.calls.some(([command]) => command === "keyring_delete");

    const remove = async () => {
      await user.click(screen.getByRole("button", { name: "OpenAI options" }));
      await user.click(await screen.findByRole("menuitem", { name: "Remove key" }));
    };

    await remove();
    await waitFor(() => expect(ask).toHaveBeenCalledTimes(1));
    expect(removed()).toBe(false);
    expect(updateSettings).not.toHaveBeenCalled();

    await remove();
    await waitFor(() =>
      expect(updateSettings).toHaveBeenCalledWith({ current_model: "", current_model_engine: "whisper" }),
    );
    expect(removed()).toBe(true);
  });

  it("marks only the suggested cloud provider as recommended", () => {
    renderModels();
    expect(screen.getAllByText("Recommended")).toHaveLength(1);
  });
});
