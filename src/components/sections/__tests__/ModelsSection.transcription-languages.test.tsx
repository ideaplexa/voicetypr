import { act, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { SettingsProvider, useSettings } from "@/contexts/SettingsContext";
import { ModelsSection } from "@/components/sections/ModelsSection";
import type { PendingLanguage } from "@/lib/engine-switch";
import type { AppSettings, LocalModelInfo } from "@/types";

const ipc = vi.hoisted(() => ({
  invoke: vi.fn<(command: string, args?: Record<string, unknown>) => Promise<unknown>>(),
  listeners: new Map<string, Set<(event: { payload: unknown }) => void>>(),
}));

vi.mock("@tauri-apps/api/core", () => ({ invoke: ipc.invoke }));
vi.mock("@/lib/platform", () => ({ isMacOS: true, isLinux: false, isWindows: false }));
vi.mock("@tauri-apps/api/event", () => ({
  listen: async (name: string, handler: (event: { payload: unknown }) => void) => {
    const listeners = ipc.listeners.get(name) ?? new Set();
    ipc.listeners.set(name, listeners);
    listeners.add(handler);
    return () => listeners.delete(handler);
  },
}));

const v2: LocalModelInfo = {
  name: "parakeet-tdt-0.6b-v2", display_name: "Parakeet V2 (English)", engine: "parakeet",
  kind: "local", downloaded: true, requires_setup: false, recommended: false, size: 480_000_000,
  speed_score: 9, accuracy_score: 8, supported_languages: ["en"], url: "", sha256: "",
};
const ultra: LocalModelInfo = {
  ...v2, name: "parakeet-ultra", display_name: "Parakeet Ultra", recommended: true,
  size: 632_162_964, accuracy_score: 10, supported_languages: ["en", "de", "pl"],
};
const v3: LocalModelInfo = {
  ...v2, name: "parakeet-tdt-0.6b-v3", display_name: "Parakeet V3", supported_languages: ["en", "de", "pl"],
};
const turbo: LocalModelInfo = {
  ...v2, name: "large-v3-turbo", display_name: "Large v3 Turbo", engine: "whisper", downloaded: false,
  supported_languages: null, size: 1_624_555_275,
};
const base: LocalModelInfo = { ...v2, name: "base.en", display_name: "Base (English)", engine: "whisper", supported_languages: null };
const source = (model: LocalModelInfo, label = model.display_name) => ({ engine: model.engine, model: model.name, label });
const germanSwitch = { language: "de", from_language: "en", from: source(v2, "Parakeet V2"), to: source(v3), reason: "as_accurate_and_faster" };
const turkishSwitch = { language: "tr", from_language: "en", from: source(v3), to: source(turbo), reason: "only_option", after_download: true };
const held: PendingLanguage = { id: 1, language: "tr", from_language: "en", from: source(v3), download: source(turbo), downloading: false, progress: 0 };

let saved: AppSettings;
let switchNotice: typeof germanSwitch | typeof turkishSwitch | null;
let pending: typeof held | null;
let undoOutcome: "removed" | "changed" | "restored";
let reject: string | null;
let modelRows: LocalModelInfo[];
const onSelect = vi.fn();
const onDownload = vi.fn();
const onCancelDownload = vi.fn();
const emit = (event: string, payload: unknown) => {
  for (const listener of ipc.listeners.get(event) ?? []) listener({ payload });
};

function Page({ progress }: { progress: Record<string, number> }) {
    const { settings } = useSettings();
    return <ModelsSection
      models={modelRows.map((model) => [model.name, model])}
      downloadProgress={progress} verifyingModels={new Set()} currentModel={settings?.current_model}
      onDownload={onDownload} onDelete={vi.fn()} onCancelDownload={onCancelDownload}
      onSelect={onSelect} refreshModels={async () => {}}
    />;
}

function show(progress: Record<string, number> = {}) {
  return <SettingsProvider><Page progress={progress} /></SettingsProvider>;
}

const spokenTrigger = () => screen.findByRole("combobox", { name: /^Languages I speak/ });
const dictationTrigger = () => screen.findByRole("combobox", { name: /^Dictating in/ });

async function chooseLanguage(name: string) {
  await userEvent.click(await dictationTrigger());
  const search = await screen.findByPlaceholderText("Search language...");
  await userEvent.type(search, name);
  await userEvent.click(await screen.findByRole("option", { name }));
}

function switched(change: typeof germanSwitch | typeof turkishSwitch) {
  saved = { ...saved, current_model: change.to.model, current_model_engine: change.to.engine, speech_language: change.language };
  switchNotice = change;
  pending = null;
}

describe("Transcription languages", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    modelRows = [ultra, v2, v3, base, turbo];
    saved = { hotkey: "CommandOrControl+Shift+Space", current_model: v3.name, current_model_engine: "parakeet", speech_language: "en", spoken_languages: ["en", "de", "pl"], theme: "system" };
    switchNotice = pending = reject = null;
    undoOutcome = "restored";
    ipc.invoke.mockImplementation(async (command, args) => {
      if (reject === command) throw "The settings could not be written.";
      switch (command) {
        case "get_settings": return saved;
        case "save_settings": saved = args?.settings as AppSettings; return null;
        case "get_model_recommendation": return source(ultra, "Parakeet Ultra");
        case "get_engine_switch": return switchNotice;
        case "get_pending_language": return pending;
        case "dismiss_pending_language":
          if (pending?.id === args?.id) {
            pending = null;
            emit("pending-language-changed", null);
          }
          return null;
        case "set_speech_language":
          if (args?.language === "tr") {
            pending = held;
            emit("pending-language-changed", pending);
            return { status: "held", pending };
          }
          switched(germanSwitch);
          return { status: "saved", language: "de", change: germanSwitch };
        case "undo_engine_switch":
          if (undoOutcome !== "restored") return { status: undoOutcome };
          saved = { ...saved, current_model: v2.name, speech_language: "en" };
          switchNotice = null;
          return { status: "restored", change: germanSwitch };
        case "switch_when_downloaded":
          return true;
        case "list_remote_servers": return [];
        default: return null;
      }
    });
    onCancelDownload.mockImplementation(() => {
      pending = null;
      emit("pending-language-changed", null);
    });
    onDownload.mockImplementation(() => {
      pending = { ...held, downloading: true };
      emit("pending-language-changed", pending);
    });
  });

  it.each(["ar", "hi"])("MOI-1533 T10 warns that Turbo will be slow for %s", async (language) => {
    pending = { ...held, language, guidance: "slow" };
    render(show());
    const notice = await screen.findByTestId("language-notice");
    expect(notice).toHaveTextContent(/and it's .*\. It will be slow on this PC\./);
    expect(within(notice).getByRole("button", { name: "Download Large v3 Turbo" })).toBeVisible();
  });

  it("MOI-1533 T10 shows no slow download offer for German", async () => {
    render(show());
    await chooseLanguage("German");
    expect(await screen.findByTestId("engine-switch-notice")).toHaveTextContent("Switched to Parakeet V3");
    expect(screen.queryByText(/It will be slow on this PC/)).not.toBeInTheDocument();
  });

  it("MOI-1533 T11 opens Cloud for Bengali without a download or a selection change", async () => {
    pending = { ...held, language: "bn", download: null, guidance: "cloud" };
    render(show());
    const notice = await screen.findByTestId("language-notice");
    expect(notice).toHaveTextContent("No on-device model transcribes Bengali well enough. Cloud models can.");
    expect(within(notice).queryByRole("button", { name: /download/i })).not.toBeInTheDocument();
    await userEvent.click(within(notice).getByRole("button", { name: "See cloud models" }));
    expect(screen.getByRole("button", { name: "Cloud", pressed: true })).toBeVisible();
    expect(screen.getByRole("radiogroup", { name: "Cloud providers" })).toBeVisible();
    expect(ipc.invoke).toHaveBeenCalledWith("dismiss_pending_language", { id: held.id });
    expect(saved.speech_language).toBe("en");
    expect(onSelect).not.toHaveBeenCalled();
    expect(onDownload).not.toHaveBeenCalled();
    await userEvent.click(screen.getByRole("button", { name: "This Mac" }));
    expect(await dictationTrigger()).toHaveTextContent("English");
    expect(screen.queryByTestId("language-notice")).not.toBeInTheDocument();
  });

  it("MOI-1533 T11 drops the held language when leaving the page", async () => {
    pending = { ...held, language: "bn", download: null, guidance: "cloud" };
    const view = render(show());
    await screen.findByRole("button", { name: "See cloud models" });
    expect(ipc.invoke).not.toHaveBeenCalledWith("dismiss_pending_language", expect.anything());
    view.unmount();
    await act(async () => {});
    expect(ipc.invoke).toHaveBeenCalledWith("dismiss_pending_language", { id: held.id });
    expect(saved.speech_language).toBe("en");
  });

  it("MOI-1533 T12 ordinary download notices don't show the Windows CPU guidance", async () => {
    pending = { ...held, language: "ar" };
    render(show());
    const notice = await screen.findByTestId("language-notice");
    expect(within(notice).getByRole("button", { name: "Download Large v3 Turbo" })).toBeVisible();
    expect(notice).not.toHaveTextContent(/It will be slow on this PC|No on-device model transcribes|Cloud models can/);
    expect(within(notice).queryByRole("button", { name: "See cloud models" })).not.toBeInTheDocument();
  });

  it("T1 keeps the dictation picker in the header for one spoken language, never inside the model options", async () => {
    saved = { ...saved, spoken_languages: ["en"] };
    render(show());
    expect(await dictationTrigger()).toHaveTextContent("English");
    await userEvent.click(screen.getByRole("button", { name: /Advanced/ }));
    const options = await screen.findByTestId("model-options");
    expect(within(options).queryByText("Dictating in")).not.toBeInTheDocument();
    expect(within(options).queryByText("Language")).not.toBeInTheDocument();
  });

  it("T2 puts Automatic then the three spoken languages before All languages in Dictating in", async () => {
    render(show());
    await userEvent.click(await dictationTrigger());
    const first = await screen.findByRole("group", { name: "Your languages" });
    const all = screen.getByRole("group", { name: "All languages" });
    const options = within(first).getAllByRole("option");
    expect(options[0]).toHaveTextContent("Automatic");
    expect(options[0]).toHaveTextContent("Picks from the languages you speak.");
    expect(options.slice(1).map((item) => item.textContent)).toEqual(["English", "German", "Polish"]);
    expect(first.compareDocumentPosition(all) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect(screen.queryByText(/^Other(?:…|\.\.\.)$/)).not.toBeInTheDocument();
  });

  it("T3 ticks a fourth spoken language without switching models", async () => {
    render(show());
    await userEvent.click(await spokenTrigger());
    expect(await screen.findByRole("group", { name: "Ticked" })).toBeInTheDocument();
    await userEvent.type(screen.getByPlaceholderText("Search languages..."), "French");
    await userEvent.click(await screen.findByRole("option", { name: "French" }));
    expect(await screen.findByRole("combobox", { name: /Languages I speak: .*French/ })).toBeInTheDocument();
    expect(saved.spoken_languages).toEqual(["en", "de", "pl", "fr"]);
    expect(ipc.invoke).not.toHaveBeenCalledWith("set_speech_language", expect.anything());
    expect(onSelect).not.toHaveBeenCalled();
    expect(screen.getByRole("radio", { name: "Use Parakeet V3" })).toBeChecked();
  });

  it("T4 changes the recommendation wording for one and several languages", async () => {
    saved = { ...saved, spoken_languages: ["en"] };
    const view = render(show());
    expect(await screen.findByText("Recommended for English")).toBeInTheDocument();
    expect(screen.getByRole("radio", { name: "Use Parakeet Ultra" })).toBeInTheDocument();
    view.unmount();
    saved = { ...saved, spoken_languages: ["en", "de", "pl"] };
    render(show());
    expect(await screen.findByText("Recommended for your languages")).toBeInTheDocument();
    expect(screen.getByRole("radio", { name: "Use Parakeet Ultra" })).toBeInTheDocument();
    expect(screen.getByRole("radio", { name: "Use Parakeet V3" })).toBeChecked();
  });

  it("T5 explains a switch and Undo restores both the model and language", async () => {
    saved = { ...saved, current_model: v2.name };
    render(show());
    await chooseLanguage("German");
    const notice = await screen.findByTestId("engine-switch-notice");
    expect(notice).toHaveTextContent("Switched to Parakeet V3");
    expect(notice).toHaveTextContent("Parakeet V2 can't transcribe German. Parakeet V3 is as accurate as any model for German, and faster.");
    expect(await dictationTrigger()).toHaveTextContent("German");
    await userEvent.click(within(notice).getByRole("button", { name: "Undo" }));
    expect(await screen.findByRole("radio", { name: "Use Parakeet V2 (English)", checked: true })).toBeInTheDocument();
    expect(await dictationTrigger()).toHaveTextContent("English");
  });

  it("T6 offers only Download after removal and only Got it after another pick", async () => {
    switched(germanSwitch);
    undoOutcome = "removed";
    modelRows = [{ ...v2, downloaded: false }, v3, base, turbo];
    const view = render(show());
    await userEvent.click(await screen.findByRole("button", { name: "Undo" }));
    let notice = await screen.findByTestId("engine-switch-notice");
    expect(notice).toHaveTextContent("Couldn't go back to Parakeet V2");
    expect(within(notice).getAllByRole("button").map((button) => button.textContent)).toEqual(["Download Parakeet V2"]);
    view.unmount();
    switched(germanSwitch);
    undoOutcome = "changed";
    render(show());
    await userEvent.click(await screen.findByRole("button", { name: "Undo" }));
    notice = await screen.findByTestId("engine-switch-notice");
    expect(notice).toHaveTextContent("Couldn't go back to Parakeet V2");
    expect(notice).toHaveTextContent("You picked another model since. Parakeet V3 stays in use.");
    expect(within(notice).getAllByRole("button").map((button) => button.textContent)).toEqual(["Got it"]);
  });

  it("T7 offers one download, shows progress with Cancel, then shows the switch", async () => {
    const view = render(show());
    await chooseLanguage("Turkish");
    const notice = await screen.findByTestId("language-notice");
    expect(notice).toHaveTextContent("No model on this Mac can transcribe Turkish");
    expect(within(notice).getAllByRole("button")).toHaveLength(1);
    await userEvent.click(within(notice).getByRole("button", { name: "Download Large v3 Turbo" }));
    expect(onDownload).toHaveBeenCalledWith(turbo.name);
    view.rerender(show({ [turbo.name]: 64 }));
    expect(await within(notice).findByRole("button", { name: "Cancel download" })).toBeInTheDocument();
    expect(notice).toHaveTextContent("Downloading Large v3 Turbo for Turkish · 64%");
    expect(notice).toHaveTextContent("You keep dictating in English with Parakeet V3 until it finishes.");
    await chooseLanguage("Turkish");
    expect(await within(notice).findByRole("button", { name: "Cancel download" })).toBeInTheDocument();
    expect(notice).toHaveTextContent("Downloading Large v3 Turbo for Turkish · 64%");
    await act(async () => {
      switched(turkishSwitch);
      emit("engine-switched", turkishSwitch);
      emit("settings-changed", null);
      emit("pending-language-changed", null);
    });
    modelRows = [v2, v3, base, { ...turbo, downloaded: true }];
    view.rerender(show());
    expect(await screen.findByText("Switched to Large v3 Turbo")).toBeInTheDocument();
    expect(screen.getByText("Parakeet V3 can't transcribe Turkish. Large v3 Turbo can.")).toBeInTheDocument();
    expect(screen.queryByTestId("language-notice")).not.toBeInTheDocument();
  });

  it("T8 says which language an incompatible model can't transcribe", async () => {
    saved = { ...saved, speech_language: "de" };
    render(show());
    await screen.findByText("In use: Parakeet V3 · On this Mac");
    expect(screen.getAllByText("Can't transcribe German")).toHaveLength(2);
  });

  it("T9 alerts on either rejected language save and keeps the previous values", async () => {
    reject = "save_settings";
    render(show());
    await userEvent.click(await spokenTrigger());
    await userEvent.type(await screen.findByPlaceholderText("Search languages..."), "French");
    await userEvent.click(await screen.findByRole("option", { name: "French" }));
    expect(await screen.findByText("Couldn't save your languages")).toBeInTheDocument();
    expect(await spokenTrigger()).not.toHaveTextContent("French");
    await userEvent.keyboard("{Escape}");
    reject = "set_speech_language";
    await chooseLanguage("German");
    expect(await screen.findByText("Couldn't change the language to German")).toBeInTheDocument();
    expect(await dictationTrigger()).toHaveTextContent("English");
    expect(screen.getByRole("radio", { name: "Use Parakeet V3" })).toBeChecked();
  });

  it("T12 reopens on the held language and Cancel returns to the saved language without a save", async () => {
    pending = { ...held, downloading: true, progress: 64 };
    render(show());
    expect(await dictationTrigger()).toHaveTextContent("Turkish");
    const notice = await screen.findByTestId("language-notice");
    expect(notice).toHaveTextContent("Downloading Large v3 Turbo for Turkish · 64%");
    await userEvent.click(within(notice).getByRole("button", { name: "Cancel download" }));
    expect(onCancelDownload).toHaveBeenCalledWith(turbo.name);
    expect(await dictationTrigger()).toHaveTextContent("English");
    expect(ipc.invoke).not.toHaveBeenCalledWith("save_settings", expect.anything());
    expect(ipc.invoke).not.toHaveBeenCalledWith("set_speech_language", expect.anything());
  });

  it("T14 alerts when the post-download save fails without changing the model or language", async () => {
    pending = { ...held, downloading: true };
    render(show({ [turbo.name]: 64 }));
    expect(await screen.findByTestId("language-notice")).toBeInTheDocument();
    await act(async () => {
      pending = null;
      emit("pending-language-changed", null);
      emit("engine-switch-save-failed", { model: turbo.name, reason: "The settings could not be written." });
    });
    expect(await screen.findByText("Couldn't switch to Large v3 Turbo")).toBeInTheDocument();
    expect(screen.getByRole("alert")).toHaveTextContent("The settings could not be written.");
    expect(screen.queryByTestId("language-notice")).not.toBeInTheDocument();
    expect(await dictationTrigger()).toHaveTextContent("English");
    expect(screen.getByRole("radio", { name: "Use Parakeet V3" })).toBeChecked();
  });
});
