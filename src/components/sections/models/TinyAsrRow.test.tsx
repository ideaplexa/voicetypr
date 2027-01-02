import { LocalModelsPanel } from "@/components/sections/models/LocalModelsPanel";
import { packList, useTinyAsrPacks, type Pack } from "@/components/sections/models/useTinyAsrPacks";
import type { SwitchSource } from "@/lib/engine-switch";
import type { ModelInfo } from "@/types";
import { invoke } from "@tauri-apps/api/core";
import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import catalog from "../../../../src-tauri/src/tinyasr/catalog.json";

const events = vi.hoisted(() => new Map<string, (payload: unknown) => void>());
vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
vi.mock("@/hooks/useTauriEvent", () => ({
  useTauriEvent: (name: string, handler: (payload: unknown) => void) => events.set(name, handler),
}));

const packs: Pack[] = catalog.packs.map(({ id, languages, sizeBytes }) => ({
  id,
  languages,
  downloadBytes: sizeBytes + 5_814_857,
  diskBytes: 0,
  installed: false,
}));

const tiny: ModelInfo = {
  name: "tinyasr",
  display_name: "TinyASR",
  engine: "tinyasr",
  kind: "local",
  recommended: false,
  downloaded: false,
  requires_setup: false,
  size: 0,
  url: "",
  sha256: "",
  speed_score: 0,
  accuracy_score: 0,
  supported_languages: [],
};
const installedTiny: ModelInfo = {
  ...tiny,
  downloaded: true,
  size: 53_900_000,
  supported_languages: ["auto", "bn"],
};
const parakeet: ModelInfo = {
  ...tiny,
  name: "parakeet-tdt-0.6b-v3",
  display_name: "Parakeet V3",
  engine: "parakeet",
  downloaded: true,
  supported_languages: ["bn", "en"],
};

const select = vi.fn();

function Panel({
  model = tiny,
  recommendation = null,
  value = "",
  language = "en",
}: {
  model?: ModelInfo;
  recommendation?: SwitchSource | null;
  value?: string;
  language?: string;
}) {
  const tinyasr = useTinyAsrPacks(true, async () => undefined);
  return (
    <LocalModelsPanel
      models={[[parakeet.name, parakeet], [model.name, model]]}
      tinyasr={tinyasr}
      recommendation={recommendation}
      recommendationHeading="Recommended for Bengali"
      value={value}
      currentModel={value}
      onValueChange={select}
      dictationLanguage={language}
      activeRemoteServer={null}
      clearActiveRemote={async () => undefined}
      downloadProgress={{}}
      downloadPhases={{}}
      verifyingModels={new Set<string>()}
      downloadErrors={{}}
      onDownload={vi.fn()}
      onDelete={vi.fn()}
      onCancelDownload={vi.fn()}
      onSelect={vi.fn()}
    />
  );
}

describe("TinyASR in the local models list", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    events.clear();
    vi.mocked(invoke).mockImplementation(async (command) =>
      command === "tinyasr_packs" ? packs : undefined,
    );
  });

  it("puts a recommended pack on the TinyASR row, with its download", async () => {
    render(<Panel language="bn" recommendation={{ engine: "tinyasr", model: "bn", label: "TinyASR" }} />);
    await userEvent.click(await screen.findByRole("button", { name: "Download Bangla · 42 MB" }));
    expect(screen.getByRole("heading", { name: "Recommended for Bengali" })).toBeInTheDocument();
    expect(invoke).toHaveBeenCalledWith("change_tinyasr_pack", { id: "bn", download: true });
  });

  it("offers one action that downloads every missing recommended pack", async () => {
    render(<Panel language="bn" recommendation={{ engine: "tinyasr", model: "bn", label: "TinyASR (bn)", packs: ["bn", "en-ru-uk"] }} />);
    const button = await screen.findByRole("button", { name: /Download Bangla \+ English/ });
    await userEvent.click(button);
    await waitFor(() =>
      expect(invoke).toHaveBeenCalledWith("change_tinyasr_pack", { id: "en-ru-uk", download: true }),
    );
    expect(invoke).toHaveBeenCalledWith("change_tinyasr_pack", { id: "bn", download: true });
    expect(vi.mocked(invoke).mock.calls.filter(([command]) => command === "change_tinyasr_pack").map(([, args]) => args)).toEqual([
      { id: "bn", download: true },
      { id: "en-ru-uk", download: true },
    ]);
  });

  it("shows Use TinyASR when every recommended pack is installed", async () => {
    const installed = packs.map((pack) =>
      pack.id === "bn" || pack.id === "en-ru-uk"
        ? { ...pack, installed: true, diskBytes: pack.downloadBytes }
        : pack,
    );
    vi.mocked(invoke).mockImplementation(async (command) =>
      command === "tinyasr_packs" ? installed : undefined,
    );
    render(
      <Panel
        model={{ ...installedTiny, supported_languages: ["auto", "bn", "en", "ru", "uk"] }}
        language="bn"
        recommendation={{ engine: "tinyasr", model: "bn", label: "TinyASR", packs: ["bn", "en-ru-uk"] }}
      />,
    );
    expect(await screen.findByRole("radio", { name: "Use TinyASR" })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /Download Bangla/ })).not.toBeInTheDocument();
  });

  it("ranks the English packs as the backend picks them", () => {
    expect(packList(packs, "en", "").slice(0, 2).map((pack) => pack.id)).toEqual(["en-ru-uk", "en-es-it-pt"]);
    const installed = packs.map((pack) => ({ ...pack, installed: pack.id === "en-fa" || pack.id === "bn" }));
    expect(packList(installed, "en", "").slice(0, 3).map((pack) => pack.id)).toEqual(["en-fa", "bn", "en-ru-uk"]);
  });

  it("does not count Auto-detect as a language", () => {
    render(<Panel model={installedTiny} language="bn" />);
    expect(screen.getByText("1 of 73 languages")).toBeInTheDocument();
    expect(screen.getByText("54 MB")).toBeInTheDocument();
  });

  it("keeps a download's progress when the drawer is closed", async () => {
    let finish: () => void = () => undefined;
    vi.mocked(invoke).mockImplementation(async (command) => {
      if (command === "tinyasr_packs") return packs;
      return new Promise<void>((resolve) => {
        finish = resolve;
      });
    });
    render(<Panel model={installedTiny} language="bn" />);
    await userEvent.click(screen.getByRole("button", { name: "TinyASR languages" }));
    await userEvent.click(await screen.findByRole("button", { name: "Download English, Russian, Ukrainian" }));
    await userEvent.click(screen.getByRole("button", { name: "TinyASR languages" }));
    expect(screen.queryByRole("textbox", { name: "Search languages" })).not.toBeInTheDocument();
    act(() => events.get("tinyasr-progress")?.({ id: "en-ru-uk", percent: 42 }));
    expect(screen.getByRole("progressbar", { name: "Downloading English, Russian, Ukrainian" })).toHaveAttribute("aria-valuenow", "42");
    await act(async () => finish());
    await waitFor(() => expect(screen.queryByRole("progressbar")).not.toBeInTheDocument());
  });

  it("never picks another model from keys typed in the language search", async () => {
    render(<Panel model={installedTiny} value="tinyasr" language="bn" />);
    await userEvent.click(screen.getByRole("button", { name: "TinyASR languages" }));
    const search = screen.getByRole("textbox", { name: "Search languages" });
    await userEvent.type(search, "a{ArrowLeft}{ArrowRight}{ArrowUp}{ArrowDown}");
    await userEvent.clear(search);
    await userEvent.keyboard("{ArrowUp}{ArrowDown}{ArrowLeft}{ArrowRight}");
    expect(select).not.toHaveBeenCalled();
  });
});
