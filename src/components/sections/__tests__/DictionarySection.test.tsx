import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { invoke } from "@tauri-apps/api/core";
import { DictionarySection } from "../DictionarySection";
import { EnhancementSettings } from "@/components/EnhancementSettings";
import { useWritingSettings } from "@/state/writingSettings";
import { defaultWritingSettings } from "@/types/writing";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
vi.mock("sonner", () => ({ toast: { error: vi.fn() } }));

beforeEach(() => {
  vi.clearAllMocks();
  useWritingSettings.setState({ settings: defaultWritingSettings, loaded: false });
  vi.mocked(invoke).mockImplementation(async (command) => {
    if (command === "get_writing_settings") return defaultWritingSettings;
    return undefined;
  });
});

async function ready() {
  render(<DictionarySection />);
  await waitFor(() => expect(screen.getByRole("button", { name: "Add word" })).toBeEnabled());
}

async function selectTab(user: ReturnType<typeof userEvent.setup>, name: "Corrections" | "Snippets") {
  await user.click(screen.getByRole("tab", { name: new RegExp(`^${name} \\d+$`) }));
  return within(screen.getByRole("region", { name }));
}

describe("Dictionary", () => {
  it("adds, edits, searches and deletes words with their spoken form and language", async () => {
    const user = userEvent.setup();
    await ready();
    expect(screen.getByRole("tab", { name: "Words 0" })).toBeInTheDocument();
    expect(screen.getByRole("tab", { name: "Corrections 0" })).toBeInTheDocument();
    expect(screen.getByRole("tab", { name: "Snippets 0" })).toBeInTheDocument();
    expect(screen.getByText("No words yet — add names, brands and jargon so Voicetypr spells them right.")).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Add word" }));
    await user.type(screen.getByLabelText("Canonical"), "Voicetypr");
    await user.type(screen.getByLabelText("Spoken"), "voice typer");
    await user.type(screen.getByLabelText("Language"), "en");
    await user.click(screen.getByRole("button", { name: "Save" }));
    expect(useWritingSettings.getState().settings.custom_words).toEqual([
      { phrase: "Voicetypr", spoken_form: "voice typer", language: "en", enabled: true },
    ]);
    expect(screen.getByRole("tab", { name: "Words 1" })).toBeInTheDocument();
    expect(screen.getByRole("cell", { name: "voice typer" })).toBeInTheDocument();
    await user.type(screen.getByRole("textbox", { name: "Search words" }), "missing");
    expect(screen.queryByRole("cell", { name: "Voicetypr" })).not.toBeInTheDocument();
    await user.clear(screen.getByRole("textbox", { name: "Search words" }));
    await user.type(screen.getByRole("textbox", { name: "Search words" }), "voice typer");
    expect(screen.getByRole("cell", { name: "Voicetypr" })).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Edit row 1" }));
    await user.clear(screen.getByLabelText("Canonical"));
    await user.type(screen.getByLabelText("Canonical"), "VoiceTypr");
    await user.click(screen.getByRole("button", { name: "Save" }));
    await user.click(screen.getByRole("button", { name: "Delete row 1" }));
    expect(useWritingSettings.getState().settings.custom_words).toEqual([]);
    expect(screen.getByRole("tab", { name: "Words 0" })).toBeInTheDocument();
  });

  it("adds, edits, searches and deletes corrections", async () => {
    const user = userEvent.setup();
    await ready();
    const region = await selectTab(user, "Corrections");
    expect(region.getByText("No corrections yet — add a phrase and its exact replacement.")).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Add rule" }));
    await user.type(screen.getByLabelText("Match"), "voice typer");
    await user.type(screen.getByLabelText("Replace"), "Voicetypr");
    await user.click(screen.getByRole("button", { name: "Save" }));
    await user.type(screen.getByRole("textbox", { name: "Search corrections" }), "other");
    expect(region.queryByRole("cell", { name: "voice typer" })).not.toBeInTheDocument();
    await user.clear(screen.getByRole("textbox", { name: "Search corrections" }));
    expect(region.getByRole("cell", { name: "Voicetypr" })).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Edit row 1" }));
    await user.clear(screen.getByLabelText("Replace"));
    await user.type(screen.getByLabelText("Replace"), "VoiceTypr");
    await user.click(screen.getByRole("button", { name: "Save" }));
    expect(useWritingSettings.getState().settings.replacements[0]?.to).toBe("VoiceTypr");
    await user.click(screen.getByRole("button", { name: "Delete row 1" }));
    expect(useWritingSettings.getState().settings.replacements).toEqual([]);
  });

  it("adds, edits, searches and deletes snippets while retaining literal mode", async () => {
    const user = userEvent.setup();
    await ready();
    const region = await selectTab(user, "Snippets");
    expect(region.getByText("No snippets yet — save text to insert with a spoken trigger.")).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Add saved text" }));
    await user.type(screen.getByLabelText("Insert"), "signature");
    await user.type(screen.getByLabelText("Text to insert"), "Best, Moinul");
    await user.click(screen.getByRole("button", { name: "Save" }));
    expect(useWritingSettings.getState().settings.snippets[0]).toMatchObject({ trigger: "insert signature", body: "Best, Moinul", preserve_literal: true });
    await user.type(screen.getByRole("textbox", { name: "Search snippets" }), "absent");
    expect(region.queryByRole("cell", { name: "insert signature" })).not.toBeInTheDocument();
    await user.clear(screen.getByRole("textbox", { name: "Search snippets" }));
    await user.click(screen.getByRole("button", { name: "Edit row 1" }));
    await user.clear(screen.getByLabelText("Text to insert"));
    await user.type(screen.getByLabelText("Text to insert"), "Thanks, Moinul");
    await user.click(screen.getByRole("switch", { name: "Keep text exact" }));
    await user.click(screen.getByRole("button", { name: "Save" }));
    expect(useWritingSettings.getState().settings.snippets[0]).toMatchObject({ body: "Thanks, Moinul", preserve_literal: false });
    await user.click(screen.getByRole("button", { name: "Delete row 1" }));
    expect(useWritingSettings.getState().settings.snippets).toEqual([]);
  });

  it("queues rapid Polish app-style and Dictionary edits in order with both in the last save", async () => {
    let releaseFirst: (() => void) | undefined;
    const firstSave = new Promise<void>((resolve) => { releaseFirst = resolve; });
    let writes = 0;
    vi.mocked(invoke).mockImplementation(async (command) => {
      if (command === "get_writing_settings") return defaultWritingSettings;
      if (command === "update_writing_settings") {
        writes += 1;
        if (writes === 1) await firstSave;
      }
      return undefined;
    });
    function PolishAndDictionary() {
      const settings = useWritingSettings((state) => state.settings);
      const update = useWritingSettings((state) => state.update);
      const loaded = useWritingSettings((state) => state.loaded);
      return <>
        <EnhancementSettings preset="PersonalDictation" finalTextLanguage="same_as_transcript" writingSettings={settings}
          aiFormattingEnabled={false} onPresetChange={() => {}}
          onFinalTextLanguageChange={() => {}} onWritingSettingsChange={update} writingSettingsDisabled={!loaded} />
        <DictionarySection />
      </>;
    }
    render(<PolishAndDictionary />);
    await waitFor(() => expect(screen.getByRole("button", { name: "Add app rule" })).toBeEnabled());
    await userEvent.click(screen.getByRole("button", { name: "Add app rule" }));
    fireEvent.change(screen.getByRole("textbox", { name: "App name 1" }), { target: { value: "Slack" } });
    await userEvent.click(screen.getByRole("button", { name: "Add word" }));
    fireEvent.change(screen.getByLabelText("Canonical"), { target: { value: "Voicetypr" } });
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    await act(async () => { releaseFirst?.(); });
    await waitFor(() => {
      const calls = vi.mocked(invoke).mock.calls.filter(([command]) => command === "update_writing_settings");
      expect(calls).toHaveLength(3);
      expect(calls[2]?.[1]).toEqual({ settings: expect.objectContaining({
        app_formatting_rules: [expect.objectContaining({ app_name: "Slack" })],
        custom_words: [expect.objectContaining({ phrase: "Voicetypr" })],
      }) });
    });
  });
});

describe("Industry packs", () => {
  it("shows pack metadata and persists one-click toggles", async () => {
    const packs = [
      {
        id: "test-legal",
        name: "Legal Test Pack",
        description: "Legal test terms.",
        languages: ["en", "de"],
        term_count: 12,
      },
      {
        id: "test-dev",
        name: "Dev Test Pack",
        description: "Developer test terms.",
        languages: ["universal"],
        term_count: 8,
      },
    ];
    vi.mocked(invoke).mockImplementation(async (command) => {
      if (command === "get_writing_settings") return defaultWritingSettings;
      if (command === "list_dictionary_packs") return packs;
      return undefined;
    });
    const user = userEvent.setup();
    await ready();

    expect(screen.getByText("Industry packs")).toBeInTheDocument();
    expect(screen.getByText(/stored on this device/i)).toBeInTheDocument();
    expect(screen.getByText(/always take priority/i)).toBeInTheDocument();
    expect(screen.getByText("Legal Test Pack")).toBeInTheDocument();
    expect(screen.getByText("12 terms")).toBeInTheDocument();
    expect(screen.getByText("All languages")).toBeInTheDocument();
    expect(screen.getByText("EN")).toBeInTheDocument();
    expect(screen.getByText("DE")).toBeInTheDocument();

    await user.click(screen.getByRole("switch", { name: "Enable Legal Test Pack" }));
    expect(useWritingSettings.getState().settings.enabled_dictionary_packs).toEqual(["test-legal"]);
    await waitFor(() => expect(vi.mocked(invoke)).toHaveBeenCalledWith("update_writing_settings", {
      settings: expect.objectContaining({ enabled_dictionary_packs: ["test-legal"] }),
    }));

    await user.click(screen.getByRole("switch", { name: "Enable Dev Test Pack" }));
    expect(useWritingSettings.getState().settings.enabled_dictionary_packs).toEqual([
      "test-legal",
      "test-dev",
    ]);
    await user.click(screen.getByRole("switch", { name: "Disable Legal Test Pack" }));
    expect(useWritingSettings.getState().settings.enabled_dictionary_packs).toEqual(["test-dev"]);
    await waitFor(() => expect(vi.mocked(invoke)).toHaveBeenCalledWith("update_writing_settings", {
      settings: expect.objectContaining({ enabled_dictionary_packs: ["test-dev"] }),
    }));
  });
});

describe("Dictionary regression cases", () => {
  it.each([
    ["words", "custom_words", { phrase: "Legacy", language: "d", enabled: true }, "Add word", "Canonical", null],
    ["corrections", "replacements", { from: "Legacy", to: "A", language: "d", enabled: true }, "Add rule", "Match", "Replace"],
    ["snippets", "snippets", { trigger: "insert legacy", body: "A", language: "d", enabled: true, preserve_literal: true }, "Add saved text", "Insert", "Text to insert"],
  ] as const)("preserves a legacy invalid %s row while saving another entry", async (kind, key, legacy, addLabel, field, otherField) => {
    const initial = { ...defaultWritingSettings, [key]: [legacy] };
    vi.mocked(invoke).mockImplementation(async (command) => command === "get_writing_settings" ? initial : undefined);
    const user = userEvent.setup();
    await ready();
    if (kind !== "words") await user.click(screen.getByRole("tab", { name: new RegExp(`^${kind}`, "i") }));
    expect(screen.getByRole("status")).toHaveTextContent("Unsupported language scope; preserved.");
    await user.click(screen.getByRole("button", { name: addLabel }));
    await user.type(screen.getByLabelText(field), "New");
    if (otherField) await user.type(screen.getByLabelText(otherField), "B");
    expect(screen.getByRole("button", { name: "Save" })).toBeEnabled();
    await user.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(vi.mocked(invoke)).toHaveBeenCalledWith("update_writing_settings", {
      settings: expect.objectContaining({ [key]: [legacy, expect.objectContaining({ language: null })] }),
    }));
    expect(useWritingSettings.getState().settings[key][0]).toEqual(legacy);
  });

  it("allows non-language edits to a legacy row but rejects a changed invalid scope", async () => {
    const legacy = { phrase: "Legacy", language: "d", enabled: true };
    vi.mocked(invoke).mockImplementation(async (command) => command === "get_writing_settings"
      ? { ...defaultWritingSettings, custom_words: [legacy] } : undefined);
    const user = userEvent.setup();
    await ready();
    await user.click(screen.getByRole("button", { name: "Edit row 1" }));
    await user.type(screen.getByLabelText("Spoken"), "alternate");
    expect(screen.getByRole("button", { name: "Save" })).toBeEnabled();
    await user.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(vi.mocked(invoke)).toHaveBeenCalledWith("update_writing_settings", {
      settings: expect.objectContaining({ custom_words: [{ ...legacy, spoken_form: "alternate" }] }),
    }));
    await user.click(screen.getByRole("button", { name: "Edit row 1" }));
    await user.type(screen.getByLabelText("Language"), "x");
    expect(screen.getByRole("button", { name: "Save" })).toBeDisabled();
  });

  it.each([
    ["words", "custom_words", "Add word", "Canonical", "Alpha", null],
    ["corrections", "replacements", "Add rule", "Match", "Alpha", "Replace"],
    ["snippets", "snippets", "Add saved text", "Insert", "note", "Text to insert"],
  ] as const)("blocks invalid language saves for %s and associates the inline error with the field", async (kind, key, addLabel, field, value, otherField) => {
    const user = userEvent.setup();
    await ready();
    if (kind !== "words") await user.click(screen.getByRole("tab", { name: new RegExp(`^${kind}`, "i") }));
    await user.click(screen.getByRole("button", { name: addLabel }));
    await user.type(screen.getByLabelText(field), value);
    if (otherField) await user.type(screen.getByLabelText(otherField), "Test");
    const language = screen.getByLabelText("Language");
    await user.type(language, "d");
    expect(language).toHaveAttribute("aria-invalid", "true");
    expect(language).toHaveAccessibleDescription(/supported language code/);
    expect(screen.getByRole("button", { name: "Save" })).toBeDisabled();
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    expect(useWritingSettings.getState().settings[key]).toEqual([]);
    expect(vi.mocked(invoke).mock.calls.filter(([command]) => command === "update_writing_settings")).toHaveLength(0);
    await user.clear(language);
    await user.type(language, " DE-at ");
    expect(language).toHaveAttribute("aria-invalid", "false");
    expect(screen.getByRole("button", { name: "Save" })).toBeEnabled();
    await user.click(screen.getByRole("button", { name: "Save" }));
    expect(useWritingSettings.getState().settings[key][0]?.language).toBe("de");
    await waitFor(() => expect(vi.mocked(invoke).mock.calls.filter(([command]) => command === "update_writing_settings")).toHaveLength(1));
  });

  it.each([
    ["words", "custom_words", { phrase: "Alpha", enabled: true }, { phrase: "Beta", enabled: true }, "Canonical"],
    ["corrections", "replacements", { from: "Alpha", to: "A", enabled: true }, { from: "Beta", to: "B", enabled: true }, "Match"],
    ["snippets", "snippets", { trigger: "insert Alpha", body: "A", enabled: true, preserve_literal: true }, { trigger: "insert Beta", body: "B", enabled: true, preserve_literal: true }, "Insert"],
  ] as const)("keeps %s editing attached to Beta across a rejected delete", async (kind, key, alpha, beta, field) => {
    const initial = { ...defaultWritingSettings, [key]: [alpha, beta] };
    let saves = 0;
    let rejectSave: ((reason: Error) => void) | undefined;
    const pending = new Promise<void>((_, reject) => { rejectSave = reject; });
    vi.mocked(invoke).mockImplementation(async (command) => {
      if (command === "get_writing_settings") return initial;
      if (command === "update_writing_settings") return ++saves === 1 ? pending : undefined;
      return undefined;
    });
    const user = userEvent.setup();
    render(<DictionarySection />);
    await waitFor(() => expect(screen.getByRole("button", { name: "Add word" })).toBeEnabled());
    if (kind !== "words") await user.click(screen.getByRole("tab", { name: new RegExp(`^${kind}`, "i") }));
    await user.click(screen.getByRole("button", { name: "Delete row 1" }));
    await user.click(screen.getByRole("button", { name: "Edit row 1" }));
    await act(async () => { rejectSave?.(new Error("save rejected")); });
    if (screen.queryByLabelText(field)) {
      await user.clear(screen.getByLabelText(field));
      await user.type(screen.getByLabelText(field), kind === "snippets" ? "Gamma" : "Gamma");
      await user.click(screen.getByRole("button", { name: "Save" }));
      const rows = useWritingSettings.getState().settings[key];
      expect(rows[0]).toEqual(alpha);
      expect(JSON.stringify(rows[1])).toContain("Gamma");
    } else {
      expect(screen.queryByRole("button", { name: "Save" })).not.toBeInTheDocument();
    }
  });

  it("uses tablist, tabs, panels and arrow keys", async () => {
    const user = userEvent.setup();
    await ready();
    const tabs = screen.getByRole("tablist", { name: "Dictionary tabs" });
    expect(within(tabs).getAllByRole("tab")).toHaveLength(3);
    const words = within(tabs).getByRole("tab", { name: /^Words/ });
    expect(words).toHaveAttribute("aria-controls");
    expect(screen.getByRole("tabpanel")).toHaveAttribute("id", words.getAttribute("aria-controls"));
    words.focus();
    await user.keyboard("{ArrowRight}");
    expect(within(tabs).getByRole("tab", { name: /^Corrections/ })).toHaveAttribute("aria-selected", "true");
  });

  it("closes a word editor when an external list reorder moves its source", async () => {
    const alpha = { phrase: "Alpha", enabled: true };
    const beta = { phrase: "Beta", enabled: true };
    vi.mocked(invoke).mockImplementation(async (command) => command === "get_writing_settings"
      ? { ...defaultWritingSettings, custom_words: [alpha, beta] } : undefined);
    const user = userEvent.setup();
    render(<DictionarySection />);
    await waitFor(() => expect(screen.getByRole("button", { name: "Add word" })).toBeEnabled());
    await user.click(screen.getByRole("button", { name: "Edit row 2" }));
    expect(screen.getByLabelText("Canonical")).toHaveValue("Beta");
    act(() => useWritingSettings.setState((state) => ({ settings: { ...state.settings, custom_words: [beta, alpha] } })));
    expect(screen.queryByLabelText("Canonical")).not.toBeInTheDocument();
  });

  it.each([
    ["words", "custom_words", { phrase: " Alpha ", enabled: true }, "Canonical", "alpha", /already exists/],
    ["corrections", "replacements", { from: " Alpha ", to: "A", enabled: true }, "Match", "alpha", /already exists/],
    ["snippets", "snippets", { trigger: "insert Alpha", body: "A", language: null, enabled: true, preserve_literal: true }, "Insert", "ALPHA", /already exists/],
  ] as const)("rejects normalized duplicate %s entries", async (kind, key, existing, field, value, message) => {
    vi.mocked(invoke).mockImplementation(async (command) => command === "get_writing_settings" ? { ...defaultWritingSettings, [key]: [existing] } : undefined);
    const user = userEvent.setup();
    render(<DictionarySection />);
    await waitFor(() => expect(screen.getByRole("button", { name: "Add word" })).toBeEnabled());
    if (kind !== "words") await user.click(screen.getByRole("tab", { name: new RegExp(`^${kind}`, "i") }));
    await user.click(screen.getByRole("button", { name: kind === "words" ? "Add word" : kind === "corrections" ? "Add rule" : "Add saved text" }));
    await user.type(screen.getByLabelText(field), value);
    if (kind === "corrections") await user.type(screen.getByLabelText("Replace"), "B");
    if (kind === "snippets") await user.type(screen.getByLabelText("Text to insert"), "B");
    expect(screen.getByRole("alert")).toHaveTextContent(message);
    expect(screen.getByRole("button", { name: "Save" })).toBeDisabled();
  });

  it("rejects whitespace-only words and shows the inline error", async () => {
    const user = userEvent.setup();
    await ready();
    await user.click(screen.getByRole("button", { name: "Add word" }));
    await user.type(screen.getByLabelText("Canonical"), "   ");
    expect(screen.getByRole("alert")).toHaveTextContent("Enter a word or phrase.");
    expect(screen.getByRole("button", { name: "Save" })).toBeDisabled();
  });

  it("blocks snippet triggers in overlapping scopes and allows distinct languages", async () => {
    const existing = { trigger: "insert note", body: "A", language: "en", enabled: true, preserve_literal: true };
    vi.mocked(invoke).mockImplementation(async (command) => command === "get_writing_settings"
      ? { ...defaultWritingSettings, snippets: [existing] } : undefined);
    const user = userEvent.setup();
    render(<DictionarySection />);
    await waitFor(() => expect(screen.getByRole("button", { name: "Add word" })).toBeEnabled());
    await user.click(screen.getByRole("tab", { name: /^Snippets/ }));
    await user.click(screen.getByRole("button", { name: "Add saved text" }));
    await user.type(screen.getByLabelText("Insert"), "NOTE");
    await user.type(screen.getByLabelText("Text to insert"), "B");
    expect(screen.getByRole("button", { name: "Save" })).toBeDisabled();
    await user.type(screen.getByLabelText("Language"), "de");
    expect(screen.getByRole("button", { name: "Save" })).toBeEnabled();
    await user.clear(screen.getByLabelText("Language"));
    await user.type(screen.getByLabelText("Language"), "en");
    expect(screen.getByRole("button", { name: "Save" })).toBeDisabled();
  });

  it("keeps an existing per-app override's original-words choice without renaming it", async () => {
    render(<EnhancementSettings preset="CleanDictation" finalTextLanguage="same_as_transcript"
      writingSettings={{ ...defaultWritingSettings, app_formatting_rules: [{ app_name: "Slack", preset: "PersonalDictation", enabled: true, press_enter: false, delivery_mode: "text" }] }}
      aiFormattingEnabled={false} onPresetChange={() => {}}
      onFinalTextLanguageChange={() => {}} onWritingSettingsChange={() => {}} />);
    await userEvent.click(screen.getByRole("button", { name: "Slack · Original words" }));
    const picker = screen.getByRole("combobox", { name: "Style for Slack" });
    expect(picker).toHaveTextContent("Original words");
    expect(picker).not.toHaveTextContent("PersonalDictation");
  });
});

it("saves a named scope, filters by it and resets usage separately", async () => {
  const user = userEvent.setup();
  await ready();
  await user.click(screen.getByRole("button", { name: "Add word" }));
  await user.type(screen.getByLabelText("Canonical"), "JEV");
  await user.selectOptions(screen.getByLabelText("Scope"), "app");
  expect(screen.getByRole("button", { name: "Save" })).toBeDisabled();
  await user.type(screen.getByLabelText("App name"), " Slack ");
  vi.mocked(invoke).mockImplementation(async (command) =>
    command === "get_vocabulary_usage" ? [{ hit_count: 7, last_used_at: 123 }] : undefined,
  );
  await user.click(screen.getByRole("button", { name: "Save" }));
  expect(await screen.findByText("7 hits")).toBeInTheDocument();
  expect(useWritingSettings.getState().settings.custom_words[0]?.scope).toEqual({ kind: "app", app_name: "Slack" });
  await user.selectOptions(screen.getByLabelText("Filter by scope"), "global");
  expect(screen.queryByText("JEV")).not.toBeInTheDocument();
  await user.selectOptions(screen.getByLabelText("Filter by scope"), "app:slack");
  expect(screen.getByText("JEV")).toBeInTheDocument();
  await user.click(screen.getByRole("button", { name: "Reset usage" }));
  expect(invoke).toHaveBeenCalledWith("reset_vocabulary_usage");
});

it("creates, displays, filters, edits and resets stale project-scoped words", async () => {
  const user = userEvent.setup();
  await ready();
  await user.click(screen.getByRole("button", { name: "Add word" }));
  await user.type(screen.getByLabelText("Canonical"), "HyperFrames");
  await user.selectOptions(screen.getByLabelText("Scope"), "project");
  expect(screen.getByRole("alert")).toHaveTextContent("Enter a project name.");
  expect(screen.getByRole("button", { name: "Save" })).toBeDisabled();
  await user.type(screen.getByLabelText("Project name"), " voicetypr ");
  await user.click(screen.getByRole("button", { name: "Save" }));
  expect(useWritingSettings.getState().settings.custom_words[0]?.scope).toEqual({
    kind: "project",
    project_name: "voicetypr",
  });
  const table = within(screen.getByRole("region", { name: "Dictionary" }));
  expect(table.getByText("Project: voicetypr")).toBeInTheDocument();
  await user.selectOptions(screen.getByLabelText("Filter by scope"), "global");
  expect(table.queryByText("HyperFrames")).not.toBeInTheDocument();
  await user.selectOptions(screen.getByLabelText("Filter by scope"), "project:voicetypr");
  expect(table.getByText("HyperFrames")).toBeInTheDocument();

  await user.click(screen.getByRole("button", { name: "Edit row 1" }));
  await user.clear(screen.getByLabelText("Project name"));
  await user.type(screen.getByLabelText("Project name"), "my-repo");
  await user.click(screen.getByRole("button", { name: "Save" }));
  expect(useWritingSettings.getState().settings.custom_words[0]?.scope).toEqual({
    kind: "project",
    project_name: "my-repo",
  });
  expect(table.getByText("Project: my-repo")).toBeInTheDocument();

  await user.selectOptions(screen.getByLabelText("Filter by scope"), "project:my-repo");
  await user.click(screen.getByRole("button", { name: "Delete row 1" }));
  expect(screen.getByLabelText("Filter by scope")).toHaveValue("all");
});
