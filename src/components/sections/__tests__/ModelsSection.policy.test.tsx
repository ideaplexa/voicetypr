import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { ModelsSection } from "../ModelsSection";
import type { CloudModelInfo, LocalModelInfo, ModelInfo } from "@/types";

const app = vi.hoisted(() => ({ model: "soniox", engine: "soniox" }));

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn() }));
vi.mock("@/contexts/SettingsContext", () => ({
  useSettings: () => ({
    settings: {
      current_model: app.model,
      current_model_engine: app.engine,
      speech_language: "de",
      spoken_languages: ["de"],
    },
    updateSettings: vi.fn().mockResolvedValue(undefined),
    refreshSettings: vi.fn().mockResolvedValue(undefined),
  }),
}));

const local: LocalModelInfo = {
  name: "base.en",
  display_name: "Base (English)",
  engine: "whisper",
  kind: "local",
  recommended: false,
  downloaded: true,
  requires_setup: false,
  size: 147_964_211,
  url: "",
  sha256: "",
  speed_score: 9,
  accuracy_score: 5,
  supported_languages: null,
};
const soniox: CloudModelInfo = {
  ...local,
  name: "soniox",
  display_name: "Soniox",
  engine: "soniox",
  kind: "cloud",
  underlying_model: "stt-async-v6",
  available_models: [{ id: "stt-async-v6", display_name: "Soniox v6" }],
};

beforeEach(() => {
  vi.mocked(listen).mockResolvedValue(vi.fn());
  vi.mocked(invoke).mockReset();
  vi.mocked(invoke).mockImplementation(async (command) => {
    if (command === "get_enterprise_policy") {
      return { local_only: true, disable_cloud_stt: true, disable_network_sharing: true };
    }
    if (command === "source_choice_required") return false;
    if (command === "get_active_remote_server") return null;
    if (command === "list_remote_servers" || command === "discover_remote_servers") return [];
    if (command === "get_language_status") {
      return {
        resolution: { status: "unsupported", requested: "de", used: "en" },
        alternative: { engine: "soniox", model: "soniox", label: "Soniox" },
        supported: ["en"],
        source_label: "Base (English)",
        download: null,
        no_local_model: false,
      };
    }
    return undefined;
  });
});

function renderModels(currentModel: string) {
  const onSelect = vi.fn();
  render(
    <ModelsSection
      models={[["base.en", local], ["soniox", soniox]] as [string, ModelInfo][]}
      downloadProgress={{}}
      verifyingModels={new Set()}
      currentModel={currentModel}
      onDownload={vi.fn()}
      onDelete={vi.fn()}
      onCancelDownload={vi.fn()}
      onSelect={onSelect}
      refreshModels={vi.fn().mockResolvedValue(undefined)}
    />,
  );
  return onSelect;
}

describe("ModelsSection under a cloud block", () => {
  it("shows a blocked cloud source as needing a local model and opens the local tab", async () => {
    app.model = "soniox";
    app.engine = "soniox";
    renderModels("soniox");
    expect(await screen.findByText("Local model required")).toBeInTheDocument();
    expect(screen.queryByText("In use")).not.toBeInTheDocument();
    await waitFor(() =>
      expect(screen.getByRole("button", { name: /^This (Mac|PC)$/ })).toHaveAttribute("aria-pressed", "true"),
    );

    await userEvent.click(screen.getByRole("button", { name: "Cloud" }));
    expect(screen.queryByText("In use")).not.toBeInTheDocument();
    expect(screen.getByRole("radio", { name: "Use Soniox" })).toHaveAttribute("aria-disabled", "true");
    expect(invoke).not.toHaveBeenCalledWith("discover_remote_servers", expect.anything());
  });

  it("does not offer or save a blocked cloud source from the language notice", async () => {
    app.model = "base.en";
    app.engine = "whisper";
    const onSelect = renderModels("base.en");
    expect(await screen.findByText("Base (English) can't transcribe German")).toBeInTheDocument();
    await waitFor(() =>
      expect(screen.queryByRole("button", { name: "Use Soniox for German" })).not.toBeInTheDocument(),
    );
    expect(onSelect).not.toHaveBeenCalled();
  });
});
