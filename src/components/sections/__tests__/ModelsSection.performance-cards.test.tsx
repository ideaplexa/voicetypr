import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { LocalModelInfo } from "@/types";
import { ModelsSection } from "../ModelsSection";
import type { SourceFilter } from "../models/types";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn() }));

vi.mock("@/contexts/SettingsContext", () => ({
  useSettings: () => ({
    settings: {
      current_model: "tiny",
      current_model_engine: "whisper",
      speech_language: "en",
      spoken_languages: [],
    },
    updateSettings: vi.fn().mockResolvedValue(undefined),
    refreshSettings: vi.fn().mockResolvedValue(undefined),
  }),
}));

vi.mock("@/components/sections/models/WhisperSpeedCard", () => ({
  WhisperSpeedCard: () => <div data-testid="whisper-speed-card" />,
}));

vi.mock("@/components/sections/recording/TranscriptionPerformanceCard", () => ({
  TranscriptionPerformanceCard: () => <div data-testid="transcription-performance-card" />,
}));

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

function renderModels(sourceFilter: SourceFilter) {
  return render(
    <ModelsSection
      models={[["tiny", whisper]]}
      currentModel="tiny"
      sourceFilter={sourceFilter}
      onSourceFilterChange={vi.fn()}
      downloadProgress={{}}
      verifyingModels={new Set()}
      onDownload={vi.fn()}
      onDelete={vi.fn()}
      onCancelDownload={vi.fn()}
      onSelect={vi.fn()}
      refreshModels={vi.fn().mockResolvedValue(undefined)}
    />,
  );
}

async function expandAdvanced() {
  await userEvent.click(screen.getByRole("button", { name: /Advanced/ }));
}

describe("ModelsSection local performance cards", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    vi.mocked(listen).mockResolvedValue(vi.fn());
    vi.mocked(invoke).mockImplementation(async (command) => {
      if (command === "list_remote_servers" || command === "discover_remote_servers") return [];
      if (command === "get_active_remote_server") return null;
      if (command === "source_choice_required") return false;
      return null;
    });
  });

  it("hides both local performance cards behind the collapsed Advanced disclosure", () => {
    renderModels("local");

    expect(screen.queryByTestId("whisper-speed-card")).not.toBeInTheDocument();
    expect(screen.queryByTestId("transcription-performance-card")).not.toBeInTheDocument();
  });

  it.each(["local", "cloud", "remote"] as const)(
    "reveals both local performance cards inside Advanced on the %s tab while a local model is in use",
    async (sourceFilter) => {
      renderModels(sourceFilter);

      await expandAdvanced();

      expect(screen.getByTestId("whisper-speed-card")).toBeInTheDocument();
      expect(screen.getByTestId("transcription-performance-card")).toBeInTheDocument();
    },
  );
});
