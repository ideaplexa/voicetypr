import { useState } from "react";
import { act, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { ModelsSection } from "../ModelsSection";
import type { LocalModelInfo } from "@/types";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn() }));
vi.mock("@/contexts/SettingsContext", () => ({
  useSettings: () => ({
    settings: { current_model: "parakeet-tdt-0.6b-v2", current_model_engine: "parakeet", speech_language: "en" },
    updateSettings: vi.fn(),
    refreshSettings: vi.fn(),
  }),
}));

const v2: LocalModelInfo = {
  name: "parakeet-tdt-0.6b-v2",
  display_name: "Parakeet V2",
  engine: "parakeet",
  kind: "local",
  recommended: false,
  downloaded: true,
  requires_setup: false,
  size: 0,
  url: "",
  sha256: "",
  speed_score: 9,
  accuracy_score: 8,
};
const v3: LocalModelInfo = { ...v2, name: "parakeet-tdt-0.6b-v3", display_name: "Parakeet V3" };

type Handler = (event: { payload: unknown }) => void;
const handlers = new Map<string, Handler>();
type LoadState = { seq: number; model: string; phase: "loading" | "loaded" | "failed"; reason?: string };
let backendState: LoadState | null = null;
let seq = 0;
const state = (model: string, phase: LoadState["phase"], reason?: string): LoadState => ({ seq: ++seq, model, phase, reason });

const list = () => within(screen.getByRole("radiogroup", { name: "Local models" }));

function emit(event: string, payload: unknown) {
  act(() => handlers.get(event)?.({ payload }));
}

function Models() {
  const [current, setCurrent] = useState("parakeet-tdt-0.6b-v2");
  return (
    <ModelsSection
      models={[
        ["parakeet-tdt-0.6b-v2", v2],
        ["parakeet-tdt-0.6b-v3", v3],
      ]}
      currentModel={current}
      sourceFilter="local"
      downloadProgress={{}}
      verifyingModels={new Set()}
      onDownload={vi.fn()}
      onDelete={vi.fn()}
      onCancelDownload={vi.fn()}
      onSelect={(name) => {
        backendState = state(name, "loading");
        setCurrent(name);
      }}
      refreshModels={vi.fn().mockResolvedValue(undefined)}
    />
  );
}

describe("Models while a model loads", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    handlers.clear();
    backendState = null;
    seq = 0;
    vi.mocked(listen).mockImplementation((event, handler) => {
      handlers.set(event, handler as unknown as Handler);
      return Promise.resolve(vi.fn());
    });
    vi.mocked(invoke).mockImplementation((command) => {
      if (command === "list_remote_servers" || command === "discover_remote_servers") return Promise.resolve([]);
      if (command === "get_active_remote_server") return Promise.resolve(null);
      if (command === "get_model_load_state") return Promise.resolve(backendState);
      return Promise.resolve(undefined);
    });
  });

  it("says Loading on the picked model until it is loaded, then In use", async () => {
    const user = userEvent.setup();
    render(<Models />);
    await user.click(screen.getByRole("radio", { name: "Use Parakeet V3" }));

    expect(await list().findByText("Loading…")).toBeInTheDocument();
    expect(screen.getByText(/Loading Parakeet V3…/)).toBeInTheDocument();
    expect(list().queryByText("In use")).not.toBeInTheDocument();
    expect(screen.queryByText(/In use:/)).not.toBeInTheDocument();

    emit("model-load-state", { ...backendState!, phase: "loaded" });

    expect(list().queryByText("Loading…")).not.toBeInTheDocument();
    expect(list().getByText("In use")).toBeInTheDocument();
    expect(screen.getByText(/In use: Parakeet V3/)).toBeInTheDocument();
  });

  it("shows a load already running when the tab opens mid-load", async () => {
    backendState = state("parakeet-tdt-0.6b-v2", "loading");
    render(<Models />);
    expect(await list().findByText("Loading…")).toBeInTheDocument();
    expect(screen.getByText(/Loading Parakeet V2…/)).toBeInTheDocument();
  });

  it("says why a load failed and does not call the model in use", async () => {
    render(<Models />);
    await list().findByText("In use");
    const load = state("parakeet-tdt-0.6b-v2", "loading");
    emit("model-load-state", load);
    expect(list().getByText("Loading…")).toBeInTheDocument();

    emit("model-load-state", { ...load, phase: "failed", reason: "This CPU cannot run ONNX models. AVX2, FMA and associated CPU features are required." });

    const problem = screen.getByRole("alert");
    expect(problem).toHaveTextContent("Couldn't load Parakeet V2");
    expect(problem).toHaveTextContent("This model doesn’t work on this PC. Choose another model.");
    expect(problem).not.toHaveTextContent("AVX2");
    expect(list().getByText("Not loaded")).toBeInTheDocument();
    expect(list().queryByText("In use")).not.toBeInTheDocument();
    expect(screen.getByText(/Not loaded: Parakeet V2/)).toBeInTheDocument();
  });

  it("keeps the newest load when an older answer arrives late", async () => {
    render(<Models />);
    await list().findByText("In use");
    const older = state("parakeet-tdt-0.6b-v2", "loading");
    const newer = { ...older, seq: ++seq, phase: "loaded" as const };
    emit("model-load-state", newer);
    emit("model-load-state", older);
    expect(list().queryByText("Loading…")).not.toBeInTheDocument();
    expect(list().getByText("In use")).toBeInTheDocument();
  });

  it("calls a model in use again once a later load of it succeeds", async () => {
    render(<Models />);
    await list().findByText("In use");
    emit("model-load-state", state("parakeet-tdt-0.6b-v2", "failed", "Failed to load model"));
    expect(list().getByText("Not loaded")).toBeInTheDocument();
    emit("model-load-state", state("parakeet-tdt-0.6b-v2", "loaded"));
    expect(list().getByText("In use")).toBeInTheDocument();
  });

  it("does not report a failed load of a model the user has since left", async () => {
    render(<Models />);
    await list().findByText("In use");
    emit("model-load-state", state("parakeet-tdt-0.6b-v3", "failed", "Failed to load model"));
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
    expect(list().getByText("In use")).toBeInTheDocument();
  });
});
