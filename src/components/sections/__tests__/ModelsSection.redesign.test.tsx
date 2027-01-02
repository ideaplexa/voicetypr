import { act, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { ModelsSection } from "../ModelsSection";
import type { CloudModelInfo, LocalModelInfo } from "@/types";

type EventHandler = (event: { payload: unknown }) => void;
const eventHandlers = new Map<string, EventHandler>();

async function emit(event: string, payload: unknown) {
  await act(async () => {
    eventHandlers.get(event)?.({ payload });
  });
}

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn() }));
vi.mock("@/contexts/SettingsContext", () => ({
  useSettings: () => ({
    settings: {
      current_model: "parakeet-tdt-0.6b-v3",
      current_model_engine: "parakeet",
      speech_language: "en",
      spoken_languages: ["en"],
    },
    updateSettings: vi.fn().mockResolvedValue(undefined),
    refreshSettings: vi.fn().mockResolvedValue(undefined),
  }),
}));

const v3: LocalModelInfo = {
  name: "parakeet-tdt-0.6b-v3",
  display_name: "Parakeet V3",
  engine: "parakeet",
  kind: "local",
  recommended: true,
  downloaded: true,
  requires_setup: false,
  size: 500_000_000,
  url: "",
  sha256: "",
  speed_score: 9,
  accuracy_score: 9,
  supported_languages: ["en", "de"],
};
const base: LocalModelInfo = {
  ...v3,
  name: "base.en",
  display_name: "Base (English)",
  engine: "whisper",
  recommended: false,
  supported_languages: null,
  size: 147_964_211,
};
const turbo: LocalModelInfo = {
  ...v3,
  name: "large-v3-turbo",
  display_name: "Large v3 Turbo",
  engine: "whisper",
  recommended: false,
  downloaded: false,
  supported_languages: null,
  size: 1_624_555_275,
};
const large: LocalModelInfo = {
  ...turbo,
  name: "large-v3",
  display_name: "Large v3",
  size: 3_095_033_483,
};
const ultra: LocalModelInfo = {
  ...v3,
  name: "parakeet-ultra",
  display_name: "Parakeet Ultra",
  downloaded: false,
  accuracy_score: 10,
};
const leavingV3: LocalModelInfo = {
  ...v3,
  lifecycle: "leaving_soon",
  successor: {
    model: "parakeet-ultra",
    name: "Parakeet Ultra",
    reason: "Parakeet Ultra is more accurate",
  },
};
const lifecycleModels: [string, LocalModelInfo][] = [
  ["parakeet-tdt-0.6b-v3", leavingV3],
  ["parakeet-ultra", ultra],
  ["base.en", base],
];

function cloud(
  engine: CloudModelInfo["engine"],
  displayName: string,
  models: { id: string; display_name: string }[],
  ready = true,
): CloudModelInfo {
  return {
    name: engine,
    display_name: displayName,
    size: 0,
    url: "",
    sha256: "",
    downloaded: ready,
    speed_score: 8,
    accuracy_score: 8,
    recommended: false,
    engine,
    kind: "cloud",
    requires_setup: !ready,
    underlying_model: models[0]?.id,
    available_models: models,
  };
}

const soniox = cloud("soniox", "Soniox", [{ id: "stt-async-v6", display_name: "Soniox v6" }]);
const deepgram = cloud("deepgram", "Deepgram", [
  { id: "nova-3", display_name: "Nova 3" },
  { id: "nova-2", display_name: "Nova 2" },
]);
const muse = cloud("muse", "Meta Muse", [{ id: "muse-voice-transcribe-1.0", display_name: "Muse Voice Transcribe 1.0" }]);
const assemblyai = cloud("assemblyai", "AssemblyAI", [
  { id: "assemblyai-stt-3-7", display_name: "AssemblyAI 3.7" },
  { id: "universal-2", display_name: "Universal-2" },
]);
const openai = cloud("openai", "OpenAI", [{ id: "gpt-transcribe", display_name: "GPT Transcribe" }]);
const groq = cloud("groq", "Groq", [
  { id: "whisper-large-v3-turbo", display_name: "Whisper Large v3 Turbo" },
  { id: "whisper-large-v3", display_name: "Whisper Large v3" },
]);
const cohere = cloud("cohere", "Cohere", [{ id: "cohere-transcribe-2", display_name: "Cohere Transcribe 2" }]);
const gemini = cloud("gemini", "Gemini", [{ id: "gemini-transcribe-1", display_name: "Gemini Transcribe 1" }]);

const allCloud: [string, CloudModelInfo][] = [
  ["soniox", soniox],
  ["deepgram", deepgram],
  ["muse", muse],
  ["assemblyai", assemblyai],
  ["openai", openai],
  ["groq", groq],
  ["cohere", cohere],
  ["gemini", gemini],
];

function renderModels(overrides: Partial<Parameters<typeof ModelsSection>[0]> = {}) {
  const props: Parameters<typeof ModelsSection>[0] = {
    models: [
      ["parakeet-tdt-0.6b-v3", v3],
      ["base.en", base],
      ["large-v3-turbo", turbo],
      ["large-v3", large],
      ...allCloud,
    ] as [string, typeof v3][],
    downloadProgress: {},
    verifyingModels: new Set(),
    currentModel: "parakeet-tdt-0.6b-v3",
    onDownload: vi.fn(),
    onDelete: vi.fn(),
    onCancelDownload: vi.fn(),
    onSelect: vi.fn(),
    refreshModels: vi.fn().mockResolvedValue(undefined),
    ...overrides,
  };
  render(<ModelsSection {...props} />);
  return props;
}

describe("Transcription page redesign", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    eventHandlers.clear();
    vi.mocked(listen).mockImplementation(async (event, handler) => {
      eventHandlers.set(event, handler as unknown as EventHandler);
      return () => {
        eventHandlers.delete(event);
      };
    });
    vi.mocked(invoke).mockImplementation(async (command) => {
      if (command === "list_remote_servers" || command === "discover_remote_servers") return [];
      if (command === "get_active_remote_server") return null;
      if (command === "source_choice_required") return false;
      if (command === "get_soniox_storage_counts") return { filesTotal: 0, transcriptionsTotal: 0 };
      return null;
    });
  });

  it("names the page and the active source in one calm header", () => {
    renderModels();
    expect(screen.getByRole("heading", { name: "Transcription" })).toBeInTheDocument();
    expect(screen.getByText("Choose what turns your voice into text.")).toBeInTheDocument();
    expect(screen.getByText("In use: Parakeet V3 · On this Mac")).toBeInTheDocument();
    expect(screen.getByText(/Works offline on this Mac/)).toBeInTheDocument();
    expect(screen.getByRole("combobox", { name: /^Dictating in/ })).toBeInTheDocument();
  });

  it("keeps the In use bar accurate while browsing every tab without mutating the source", async () => {
    const user = userEvent.setup();
    const props = renderModels();
    for (const tab of ["Cloud", "Another computer", "This Mac"]) {
      await user.click(screen.getByRole("button", { name: tab }));
      expect(screen.getByText("In use: Parakeet V3 · On this Mac")).toBeInTheDocument();
    }
    expect(props.onSelect).not.toHaveBeenCalled();
    expect(invoke).not.toHaveBeenCalledWith("save_settings", expect.anything());
  });

  it("shows real brands, real models, and honest live/file delivery for every cloud provider", async () => {
    const user = userEvent.setup();
    renderModels({ currentModel: "soniox" });
    await user.click(screen.getByRole("button", { name: "Cloud" }));
    const group = screen.getByRole("radiogroup", { name: "Cloud providers" });

    for (const brand of ["soniox", "deepgram", "muse", "assemblyai", "openai", "groq", "cohere", "gemini"]) {
      expect(group.querySelector(`[data-brand="provider-${brand}"]`)).not.toBeNull();
    }
    const row = (id: string) =>
      within(group.querySelector(`[data-provider="${id}"]`) as HTMLElement);
    for (const live of ["soniox", "deepgram", "muse", "assemblyai"]) {
      expect(row(live).getByText("Realtime")).toBeInTheDocument();
    }
    for (const final of ["openai", "groq", "cohere", "gemini"]) {
      expect(row(final).getByText("Batch")).toBeInTheDocument();
    }
    expect(row("muse").getByText("A sentence at a time")).toBeInTheDocument();
    expect(row("assemblyai").getByText("In 32 languages")).toBeInTheDocument();
    expect(group).not.toHaveTextContent("Audio files");
    // Model dropdowns only for multi-model providers.
    for (const multi of ["Deepgram", "AssemblyAI", "Groq"]) {
      expect(within(group).getByRole("combobox", { name: `${multi} transcription model` })).toBeInTheDocument();
    }
    for (const single of ["Soniox", "Meta Muse", "OpenAI", "Cohere", "Gemini"]) {
      expect(within(group).queryByRole("combobox", { name: `${single} transcription model` })).not.toBeInTheDocument();
    }
    expect(screen.getByText(/Uses your own account\. Audio goes to the provider you pick/)).toBeInTheDocument();
  });

  it("nests Soniox stored files inside the connected Soniox row", async () => {
    const user = userEvent.setup();
    renderModels({ currentModel: "soniox" });
    await user.click(screen.getByRole("button", { name: "Cloud" }));
    const group = screen.getByRole("radiogroup", { name: "Cloud providers" });
    const sonioxRow = group.querySelector('[data-provider="soniox"]') as HTMLElement | null;
    const deepgramRow = group.querySelector('[data-provider="deepgram"]') as HTMLElement | null;
    expect(sonioxRow).not.toBeNull();
    expect(deepgramRow).not.toBeNull();
    const storage = await within(sonioxRow as HTMLElement).findByTestId("soniox-storage-footer");

    expect(within(deepgramRow as HTMLElement).queryByTestId("soniox-storage-footer")).toBeNull();
    expect(screen.getAllByTestId("soniox-storage-footer")).toHaveLength(1);
    expect(
      await within(storage).findByText(/In your account: 0 files, 0 transcripts/),
    ).toBeInTheDocument();
    expect(within(storage).getByRole("button", { name: "Retry cleanup" })).toBeInTheDocument();
  });

  it("groups local models into the router's pick, downloaded rows, and a collapsed catalog", async () => {
    const user = userEvent.setup();
    vi.mocked(invoke).mockImplementation(async (command) => {
      if (command === "get_model_recommendation")
        return { engine: "whisper", model: "large-v3-turbo", label: "Large v3 Turbo" };
      if (command === "list_remote_servers" || command === "discover_remote_servers") return [];
      if (command === "get_active_remote_server") return null;
      return null;
    });
    renderModels();
    expect(await screen.findByText("Recommended for English")).toBeInTheDocument();
    // Turbo is featured in Recommended without opening anything first.
    expect(screen.getByText("Large v3 Turbo")).toBeInTheDocument();
    expect(screen.getByRole("radio", { name: "Use Parakeet V3" })).toBeChecked();
    expect(screen.getByRole("radio", { name: "Use Base (English)" })).toBeInTheDocument();
    // The catalog stays collapsed while something is downloaded, then expands on demand.
    expect(screen.queryByText("Large v3")).not.toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: /All models/ }));
    expect(screen.getByText("Large v3")).toBeInTheDocument();
    // The featured recommendation is not repeated in the catalog.
    expect(screen.getAllByText("Large v3 Turbo")).toHaveLength(1);
  });

  it("auto-expands the catalog and searches it when nothing is downloaded yet", async () => {
    const user = userEvent.setup();
    const notDownloaded = { ...v3, downloaded: false };
    const baseNotDownloaded = { ...base, downloaded: false };
    renderModels({
      models: [
        ["parakeet-tdt-0.6b-v3", notDownloaded],
        ["base.en", baseNotDownloaded],
        ["large-v3-turbo", turbo],
      ] as [string, typeof v3][],
    });
    // Nothing downloaded: every row is reachable without opening the disclosure first.
    expect(await screen.findAllByRole("button", { name: "Download" })).not.toHaveLength(0);
    await user.type(screen.getByRole("textbox", { name: "Search models" }), "turbo");
    expect(screen.getByText("Large v3 Turbo")).toBeInTheDocument();
    expect(screen.queryByText("Base (English)")).not.toBeInTheDocument();
  });

  it("keeps real-time and performance tuning inside the collapsed Advanced disclosure", async () => {
    const user = userEvent.setup();
    renderModels();
    expect(screen.queryByTestId("model-options")).not.toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: /Advanced/ }));
    expect(await screen.findByTestId("model-options")).toBeInTheDocument();
  });
});

describe("ModelsSection: leaving-soon successor switch", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    eventHandlers.clear();
    vi.mocked(listen).mockImplementation(async (event, handler) => {
      eventHandlers.set(event, handler as unknown as EventHandler);
      return () => {
        eventHandlers.delete(event);
      };
    });
    vi.mocked(invoke).mockImplementation(async (command) => {
      if (command === "list_remote_servers" || command === "discover_remote_servers") return [];
      if (command === "get_active_remote_server") return null;
      if (command === "source_choice_required") return false;
      if (command === "get_soniox_storage_counts") return { filesTotal: 0, transcriptionsTotal: 0 };
      return null;
    });
  });

  async function switchToUltra(overrides: Partial<Parameters<typeof ModelsSection>[0]> = {}) {
    const user = userEvent.setup();
    const onDownload = vi.fn().mockResolvedValue(undefined);
    const props = renderModels({ models: lifecycleModels, onDownload, ...overrides });
    await waitFor(() => expect(eventHandlers.has("model-downloaded")).toBe(true));
    await user.click(screen.getByRole("button", { name: "Switch to Parakeet Ultra" }));
    expect(onDownload).toHaveBeenCalledWith("parakeet-ultra");
    return props;
  }

  it("downloads the successor and switches once it is verified", async () => {
    const props = await switchToUltra();
    expect(props.onSelect).not.toHaveBeenCalled();
    await emit("model-downloaded", { model: "parakeet-ultra" });
    await waitFor(() => expect(props.onSelect).toHaveBeenCalledWith("parakeet-ultra"));
  });

  it("switches an installed non-selected leaving-soon row after its successor verifies", async () => {
    const props = await switchToUltra({ currentModel: "base.en" });
    await emit("model-downloaded", { model: "parakeet-ultra" });
    await waitFor(() => expect(props.onSelect).toHaveBeenCalledWith("parakeet-ultra"));
  });

  it("does not switch after the successor download is cancelled", async () => {
    const props = await switchToUltra();
    await emit("download-cancelled", { model: "parakeet-ultra" });
    await emit("model-downloaded", { model: "parakeet-ultra" });
    expect(props.onSelect).not.toHaveBeenCalled();
  });

  it("does not switch after a download-error event", async () => {
    const props = await switchToUltra();
    await emit("download-error", { model: "parakeet-ultra", error: "network" });
    await emit("model-downloaded", { model: "parakeet-ultra" });
    expect(props.onSelect).not.toHaveBeenCalled();
  });

  it("does not switch when starting the successor download rejects", async () => {
    const user = userEvent.setup();
    const onDownload = vi.fn().mockRejectedValue(new Error("network"));
    const props = renderModels({ models: lifecycleModels, onDownload });
    await waitFor(() => expect(eventHandlers.has("model-downloaded")).toBe(true));
    await user.click(screen.getByRole("button", { name: "Switch to Parakeet Ultra" }));
    await act(async () => {
      await Promise.resolve();
    });
    await emit("model-downloaded", { model: "parakeet-ultra" });
    expect(props.onSelect).not.toHaveBeenCalled();
  });

  it("ignores a refreshOnly model-downloaded event", async () => {
    const props = await switchToUltra();
    await emit("model-downloaded", { model: "parakeet-ultra", refreshOnly: true });
    expect(props.onSelect).not.toHaveBeenCalled();
  });
});
