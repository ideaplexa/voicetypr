import { act, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { SettingsProvider, useSettings } from "@/contexts/SettingsContext";
import { ModelsSection } from "@/components/sections/ModelsSection";
import type { AppSettings, CloudModelInfo, LocalModelInfo, ModelInfo } from "@/types";

const ipc = vi.hoisted(() => ({
  invoke: vi.fn<(command: string, args?: Record<string, unknown>) => Promise<unknown>>(),
  listeners: new Map<string, Set<(event: { payload: unknown }) => void>>(),
  toast: vi.fn(),
  toastDismiss: vi.fn(),
}));

vi.mock("@tauri-apps/api/core", () => ({ invoke: ipc.invoke }));
vi.mock("@/lib/platform", () => ({ isMacOS: true, isLinux: false, isWindows: false }));
vi.mock("sonner", () => ({
  toast: Object.assign(ipc.toast, {
    error: vi.fn(),
    success: vi.fn(),
    info: vi.fn(),
    warning: vi.fn(),
    dismiss: ipc.toastDismiss,
  }),
}));
vi.mock("@tauri-apps/api/event", () => ({
  listen: async (name: string, handler: (event: { payload: unknown }) => void) => {
    const listeners = ipc.listeners.get(name) ?? new Set();
    ipc.listeners.set(name, listeners);
    listeners.add(handler);
    return () => listeners.delete(handler);
  },
}));

const ultra: LocalModelInfo = {
  name: "parakeet-ultra",
  display_name: "Parakeet Ultra",
  engine: "parakeet",
  kind: "local",
  downloaded: true,
  requires_setup: false,
  recommended: true,
  size: 632_162_964,
  speed_score: 9,
  accuracy_score: 10,
  supported_languages: ["en", "de", "pl"],
  url: "",
  sha256: "",
};
const tinyasr: LocalModelInfo = {
  ...ultra,
  name: "tinyasr",
  display_name: "TinyASR",
  engine: "tinyasr",
  recommended: false,
  size: 100_000_000,
  supported_languages: ["bn"],
};
const soniox: CloudModelInfo = {
  name: "soniox",
  display_name: "Soniox",
  engine: "soniox",
  kind: "cloud",
  downloaded: false,
  requires_setup: true,
  recommended: false,
  size: 0,
  speed_score: 8,
  accuracy_score: 8,
  supported_languages: null,
  url: "",
  sha256: "",
  underlying_model: "stt-async-v6",
  available_models: [{ id: "stt-async-v6", display_name: "Soniox v6" }],
};

const unmanagedPolicy = {
  managed: false,
  local_only: false,
  local_only_enforced: false,
  disable_cloud_stt: false,
  disable_cloud_polish: false,
  disable_sync: false,
  disable_telemetry: false,
  disable_auto_update: false,
  disable_network_sharing: false,
  offline_license: false,
};

let saved: AppSettings;
let policy: typeof unmanagedPolicy;
let policyDeferred: Promise<typeof unmanagedPolicy> | null;
let packs: Array<{ id: string; languages: string[]; downloadBytes: number; diskBytes: number; installed: boolean }>;
const onSelect = vi.fn();

function Page() {
  const { settings } = useSettings();
  return (
    <ModelsSection
      models={[
        [ultra.name, ultra],
        [tinyasr.name, tinyasr],
        [soniox.name, soniox],
      ] as [string, ModelInfo][]}
      downloadProgress={{}}
      verifyingModels={new Set()}
      currentModel={settings?.current_model}
      onDownload={vi.fn()}
      onDelete={vi.fn()}
      onCancelDownload={vi.fn()}
      onSelect={onSelect}
      refreshModels={async () => {}}
    />
  );
}

function show() {
  return render(
    <SettingsProvider>
      <Page />
    </SettingsProvider>,
  );
}

const dictationTrigger = () => screen.findByRole("combobox", { name: /^Dictating in/ });
const spokenTrigger = () => screen.findByRole("combobox", { name: /^Languages I speak/ });

async function tickLanguage(search: string, option: string) {
  await userEvent.click(await spokenTrigger());
  await userEvent.type(await screen.findByPlaceholderText("Search languages..."), search);
  await userEvent.click(await screen.findByRole("option", { name: option }));
}

describe("Automatic language routing UI", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    localStorage.clear();
    saved = {
      hotkey: "CommandOrControl+Shift+Space",
      current_model: ultra.name,
      current_model_engine: "parakeet",
      speech_language: "en",
      spoken_languages: ["en"],
      theme: "system",
    };
    policy = { ...unmanagedPolicy };
    policyDeferred = null;
    ipc.toast.mockReturnValue("undo-toast");
    packs = [
      { id: "bn", languages: ["bn"], downloadBytes: 35_834_382, diskBytes: 80_000_000, installed: true },
      { id: "hi-mr-ur", languages: ["hi", "mr", "ur"], downloadBytes: 31_845_582, diskBytes: 0, installed: false },
    ];
    ipc.invoke.mockImplementation(async (command, args) => {
      switch (command) {
        case "get_settings":
          return saved;
        case "save_settings":
          saved = args?.settings as AppSettings;
          return null;
        case "get_model_recommendation":
          return null;
        case "get_engine_switch":
          return null;
        case "get_pending_language":
          return null;
        case "get_enterprise_policy":
          return policyDeferred ?? policy;
        case "tinyasr_packs":
          return packs;
        case "change_tinyasr_pack": {
          const id = args?.id as string;
          if (args?.download) packs = packs.map((pack) => (pack.id === id ? { ...pack, installed: true } : pack));
          return null;
        }
        case "get_language_status":
          return {
            resolution: { status: "honoured", language: saved.speech_language },
            alternative: null,
            supported: ["en", "de", "pl"],
            source_label: "Parakeet Ultra",
            download: null,
            no_local_model: false,
            local_compatible: [],
          };
        case "list_remote_servers":
          return [];
        case "get_active_remote_server":
          return null;
        default:
          return null;
      }
    });
  });

  it("turns Automatic on when a second language is ticked, and Undo returns to the first language", async () => {
    show();
    await tickLanguage("Bangla", "Bangla");
    expect(saved.spoken_languages).toEqual(["en", "bn"]);
    expect(saved.speech_language).toBe("auto");
    expect(await dictationTrigger()).toHaveTextContent("Automatic");
    const [title, options] = ipc.toast.mock.calls[0] as [
      string,
      { action?: { label: string; onClick: () => void } },
    ];
    expect(title).toBe("Automatic is on");
    expect(options.action?.label).toBe("Undo");
    await act(async () => {
      options.action?.onClick();
      await Promise.resolve();
    });
    expect(saved.speech_language).toBe("en");
    expect(saved.spoken_languages).toEqual(["en", "bn"]);
    expect(await dictationTrigger()).toHaveTextContent("English");
    expect(screen.queryByTestId("automatic-offer")).not.toBeInTheDocument();
  });

  it("dismisses the Undo toast and ignores a stale Undo after the language is unticked", async () => {
    show();
    await tickLanguage("Bangla", "Bangla");
    const [, options] = ipc.toast.mock.calls[0] as [
      string,
      { action?: { label: string; onClick: () => void } },
    ];
    await userEvent.click(await screen.findByRole("option", { name: /Bangla/ }));
    expect(saved.spoken_languages).toEqual(["en"]);
    expect(saved.speech_language).toBe("en");
    expect(ipc.toastDismiss).toHaveBeenCalledWith("undo-toast");
    await act(async () => {
      options.action?.onClick();
      await Promise.resolve();
    });
    expect(saved.spoken_languages).toEqual(["en"]);
    expect(saved.speech_language).toBe("en");
  });

  it("keeps an existing multi-language setting and offers Automatic once instead of switching silently", async () => {
    saved = { ...saved, spoken_languages: ["en", "de"] };
    show();
    const offer = await screen.findByTestId("automatic-offer");
    expect(offer).toHaveTextContent("You speak English and German. Switch between them automatically?");
    expect(saved.speech_language).toBe("en");
    expect(ipc.toast).not.toHaveBeenCalled();
    await userEvent.click(within(offer).getByRole("button", { name: "Dismiss" }));
    expect(screen.queryByTestId("automatic-offer")).not.toBeInTheDocument();
    await userEvent.click(await spokenTrigger());
    await userEvent.type(await screen.findByPlaceholderText("Search languages..."), "French");
    await userEvent.click(await screen.findByRole("option", { name: "French" }));
    expect(saved.spoken_languages).toEqual(["en", "de", "fr"]);
    expect(saved.speech_language).toBe("en");
    expect(ipc.toast).not.toHaveBeenCalled();
  });

  it("turns Automatic on from the one-time offer", async () => {
    saved = { ...saved, spoken_languages: ["en", "de"] };
    show();
    const offer = await screen.findByTestId("automatic-offer");
    await userEvent.click(within(offer).getByRole("button", { name: "Turn on Automatic" }));
    expect(saved.speech_language).toBe("auto");
    expect(await dictationTrigger()).toHaveTextContent("Automatic");
    expect(screen.queryByTestId("automatic-offer")).not.toBeInTheDocument();
  });

  it("lists each spoken language with its handler and Ready or Get button, and downloads a missing pack on click", async () => {
    saved = { ...saved, spoken_languages: ["en", "bn", "hi"] };
    show();
    const list = await screen.findByRole("list", { name: "Language readiness" });
    const rows = within(list).getAllByRole("listitem");
    expect(rows).toHaveLength(3);
    expect(rows[0]).toHaveTextContent("English");
    expect(rows[0]).toHaveTextContent("Parakeet Ultra");
    expect(rows[0]).toHaveTextContent("Ready");
    expect(rows[1]).toHaveTextContent("Bangla");
    expect(rows[1]).toHaveTextContent("TinyASR");
    expect(rows[1]).toHaveTextContent("Ready");
    expect(rows[2]).toHaveTextContent("Hindi");
    expect(rows[2]).toHaveTextContent("TinyASR");
    const getHindi = within(rows[2]).getByRole("button", { name: "Get Hindi · 32 MB" });
    await userEvent.click(getHindi);
    expect(ipc.invoke).toHaveBeenCalledWith("change_tinyasr_pack", { id: "hi-mr-ur", download: true });
  });

  it("shows the mixed-speech note with the Soniox choice when cloud is allowed", async () => {
    saved = { ...saved, speech_language: "auto", spoken_languages: ["en", "bn"] };
    show();
    const note = await screen.findByTestId("mixed-speech-note");
    expect(note).toHaveTextContent("Switching languages between sentences works on this computer.");
    expect(note).toHaveTextContent("Short English phrases inside a Bangla/Hindi sentence can be missed.");
    expect(note).toHaveTextContent("Soniox handles mixed sentences better, but sends audio to the cloud.");
    expect(within(note).getByRole("button", { name: "Keep local" })).toBeVisible();
    await userEvent.click(within(note).getByRole("button", { name: "Set up Soniox" }));
    expect(screen.queryByTestId("mixed-speech-note")).not.toBeInTheDocument();
    expect(await screen.findByText("Add Soniox API Key")).toBeVisible();
  });

  it("waits for the enterprise policy before offering the Soniox choice", async () => {
    let resolvePolicy: (value: typeof unmanagedPolicy) => void = () => {};
    policyDeferred = new Promise((resolve) => { resolvePolicy = resolve; });
    saved = { ...saved, speech_language: "auto", spoken_languages: ["en", "bn"] };
    show();
    const note = await screen.findByTestId("mixed-speech-note");
    expect(note).not.toHaveTextContent("Soniox");
    expect(within(note).queryByRole("button", { name: "Set up Soniox" })).not.toBeInTheDocument();
    await act(async () => {
      resolvePolicy({ ...unmanagedPolicy });
      await Promise.resolve();
    });
    expect(await within(note).findByRole("button", { name: "Set up Soniox" })).toBeVisible();
  });

  it.each([
    ["Local-only is on", () => ({ local_only_mode: true }), unmanagedPolicy],
    ["organization policy blocks cloud", () => ({}), { ...unmanagedPolicy, managed: true, disable_cloud_stt: true }],
  ] as const)("hides the Soniox sentence and button when %s", async (_name, settingsPatch, nextPolicy) => {
    saved = { ...saved, speech_language: "auto", spoken_languages: ["en", "hi"], ...settingsPatch() };
    policy = nextPolicy;
    show();
    const note = await screen.findByTestId("mixed-speech-note");
    expect(note).not.toHaveTextContent("Soniox");
    expect(within(note).queryByRole("button", { name: "Set up Soniox" })).not.toBeInTheDocument();
    expect(within(note).getByRole("button", { name: "Keep local" })).toBeVisible();
  });
});
