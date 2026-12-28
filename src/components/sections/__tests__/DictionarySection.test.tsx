import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { invoke } from "@tauri-apps/api/core";
import { toast } from "sonner";
import { DictionarySection } from "../DictionarySection";
import { EnhancementSettings } from "@/components/EnhancementSettings";
import { useDictionarySuggestions } from "@/state/dictionarySuggestions";
import { useWritingSettings } from "@/state/writingSettings";
import { defaultWritingSettings } from "@/types/writing";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
vi.mock("sonner", () => ({ toast: Object.assign(vi.fn(), { error: vi.fn() }) }));

beforeEach(() => {
  vi.clearAllMocks();
  useWritingSettings.setState({ settings: defaultWritingSettings, loaded: false });
  useDictionarySuggestions.setState({ suggestions: [] });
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
    expect(screen.getByRole("columnheader", { name: "Word" })).toBeInTheDocument();
    expect(screen.getByRole("columnheader", { name: "Sounds like" })).toBeInTheDocument();
    expect(screen.getByRole("columnheader", { name: "Language" })).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Add word" }));
    await user.type(screen.getByLabelText("Word"), "Voicetypr");
    await user.type(screen.getByLabelText("Sounds like"), "voice typer");
    expect(screen.getByLabelText("Language").tagName).toBe("SELECT");
    await user.selectOptions(screen.getByLabelText("Language"), "en");
    await user.click(screen.getByRole("button", { name: "Save" }));
    expect(useWritingSettings.getState().settings.custom_words).toEqual([
      { phrase: "Voicetypr", spoken_form: "voice typer", language: "en", enabled: true },
    ]);
    expect(screen.getByRole("tab", { name: "Words 1" })).toBeInTheDocument();
    expect(screen.getByRole("cell", { name: "voice typer" })).toBeInTheDocument();
    expect(screen.getByRole("cell", { name: "English" })).toBeInTheDocument();
    await user.type(screen.getByRole("textbox", { name: "Search words" }), "missing");
    expect(screen.queryByRole("cell", { name: "Voicetypr" })).not.toBeInTheDocument();
    await user.clear(screen.getByRole("textbox", { name: "Search words" }));
    await user.type(screen.getByRole("textbox", { name: "Search words" }), "voice typer");
    expect(screen.getByRole("cell", { name: "Voicetypr" })).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Edit Voicetypr" }));
    await user.clear(screen.getByLabelText("Word"));
    await user.type(screen.getByLabelText("Word"), "VoiceTypr");
    await user.click(screen.getByRole("switch", { name: "Enabled" }));
    await user.click(screen.getByRole("button", { name: "Save" }));
    expect(useWritingSettings.getState().settings.custom_words[0]).toMatchObject({ phrase: "VoiceTypr", enabled: false });
    expect(screen.getByText("Off")).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Delete VoiceTypr" }));
    expect(useWritingSettings.getState().settings.custom_words).toEqual([]);
    expect(screen.getByRole("tab", { name: "Words 0" })).toBeInTheDocument();
  });

  it("adds, edits, searches and deletes corrections", async () => {
    const user = userEvent.setup();
    await ready();
    const region = await selectTab(user, "Corrections");
    expect(region.getByText("No corrections yet — add a phrase and its exact replacement.")).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Add rule" }));
    await user.type(screen.getByLabelText("From"), "voice typer");
    await user.type(screen.getByLabelText("To"), "Voicetypr");
    await user.click(screen.getByRole("button", { name: "Save" }));
    await user.type(screen.getByRole("textbox", { name: "Search corrections" }), "other");
    expect(region.queryByRole("cell", { name: "voice typer" })).not.toBeInTheDocument();
    await user.clear(screen.getByRole("textbox", { name: "Search corrections" }));
    expect(region.getByRole("cell", { name: "Voicetypr" })).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Edit voice typer" }));
    await user.clear(screen.getByLabelText("To"));
    await user.type(screen.getByLabelText("To"), "VoiceTypr");
    await user.click(screen.getByRole("button", { name: "Save" }));
    expect(useWritingSettings.getState().settings.replacements[0]?.to).toBe("VoiceTypr");
    await user.click(screen.getByRole("button", { name: "Delete voice typer" }));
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
    await user.click(screen.getByRole("button", { name: "Edit insert signature" }));
    await user.clear(screen.getByLabelText("Text to insert"));
    await user.type(screen.getByLabelText("Text to insert"), "Thanks, Moinul");
    await user.click(screen.getByRole("switch", { name: "Keep text exact" }));
    await user.click(screen.getByRole("button", { name: "Save" }));
    expect(useWritingSettings.getState().settings.snippets[0]).toMatchObject({ body: "Thanks, Moinul", preserve_literal: false });
    await user.click(screen.getByRole("button", { name: "Delete insert signature" }));
    expect(useWritingSettings.getState().settings.snippets).toEqual([]);
  });


  it("shows learned corrections as a compact strip with one-click actions", async () => {
    vi.mocked(invoke).mockImplementation(async (command) => {
      if (command === "get_writing_settings") return defaultWritingSettings;
      if (command === "list_dictionary_suggestions") {
        return [{ id: "suggestion-1", word: "Voicetypr", heard: "voice typer", status: "pending" }];
      }
      return undefined;
    });
    await ready();
    const strip = within(await screen.findByRole("region", { name: "Suggested words" }));
    expect(strip.getByText("Suggested from your edits")).toBeInTheDocument();
    expect(strip.getByText("“Voicetypr”")).toBeInTheDocument();
    expect(strip.getByText(/instead of “voice typer”/)).toBeInTheDocument();
    expect(strip.getByRole("button", { name: "Add Voicetypr to Dictionary" })).toBeInTheDocument();
    expect(strip.getByRole("button", { name: "Dismiss Voicetypr" })).toBeInTheDocument();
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
    try {
      await waitFor(() => expect(screen.getByRole("button", { name: "Add app rule" })).toBeEnabled());
      await userEvent.click(screen.getByRole("button", { name: "Add app rule" }));
      const target = screen.getByRole("combobox", { name: "App or website 1" });
      fireEvent.change(target, { target: { value: "Slack" } });
      fireEvent.blur(target);
      await userEvent.click(screen.getByRole("button", { name: "Add word" }));
      fireEvent.change(screen.getByLabelText("Word"), { target: { value: "Voicetypr" } });
      fireEvent.click(screen.getByRole("button", { name: "Save" }));
    } finally {
      await act(async () => { releaseFirst?.(); });
    }
    await waitFor(() => {
      const calls = vi.mocked(invoke).mock.calls.filter(([command]) => command === "update_writing_settings");
      expect(calls).toHaveLength(2);
      expect(calls[1]?.[1]).toEqual({ settings: expect.objectContaining({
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

    await user.click(screen.getByRole("button", { name: /Add a word pack/ }));
    expect(await screen.findByText("Legal Test Pack")).toBeInTheDocument();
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
    ["words", "custom_words", { phrase: "Legacy", language: "d", enabled: true }, "Add word", "Word", null],
    ["corrections", "replacements", { from: "Legacy", to: "A", language: "d", enabled: true }, "Add rule", "From", "To"],
    ["snippets", "snippets", { trigger: "insert legacy", body: "A", language: "d", enabled: true, preserve_literal: true }, "Add saved text", "Insert", "Text to insert"],
  ] as const)("preserves a legacy invalid %s row while saving another entry", async (kind, key, legacy, addLabel, field, otherField) => {
    const initial = { ...defaultWritingSettings, [key]: [legacy] };
    vi.mocked(invoke).mockImplementation(async (command) => command === "get_writing_settings" ? initial : undefined);
    const user = userEvent.setup();
    await ready();
    if (kind !== "words") await user.click(screen.getByRole("tab", { name: new RegExp(`^${kind}`, "i") }));
    expect(screen.getByRole("status")).toHaveTextContent("Voicetypr doesn’t support this language. Edit to change it.");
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
    await user.click(screen.getByRole("button", { name: "Edit Legacy" }));
    await user.type(screen.getByLabelText("Sounds like"), "alternate");
    expect(screen.getByRole("button", { name: "Save" })).toBeEnabled();
    await user.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(vi.mocked(invoke)).toHaveBeenCalledWith("update_writing_settings", {
      settings: expect.objectContaining({ custom_words: [{ ...legacy, spoken_form: "alternate" }] }),
    }));
    await user.click(screen.getByRole("button", { name: "Edit Legacy" }));
    await user.selectOptions(screen.getByLabelText("Language"), "custom");
    await user.type(screen.getByLabelText("Custom language"), "x");
    await user.click(screen.getByRole("button", { name: "Save" }));
    expect(screen.getByRole("alert")).toHaveTextContent(/supported language code/);
  });

  it.each([
    ["words", "custom_words", "Add word", "Word", "Alpha", null],
    ["corrections", "replacements", "Add rule", "From", "Alpha", "To"],
    ["snippets", "snippets", "Add saved text", "Insert", "note", "Text to insert"],
  ] as const)("blocks invalid language saves for %s and associates the inline error with the field", async (kind, key, addLabel, field, value, otherField) => {
    const user = userEvent.setup();
    await ready();
    if (kind !== "words") await user.click(screen.getByRole("tab", { name: new RegExp(`^${kind}`, "i") }));
    await user.click(screen.getByRole("button", { name: addLabel }));
    await user.type(screen.getByLabelText(field), value);
    if (otherField) await user.type(screen.getByLabelText(otherField), "Test");
    await user.selectOptions(screen.getByLabelText("Language"), "custom");
    const language = screen.getByLabelText("Custom language");
    await user.type(language, "d");
    expect(language).toHaveAttribute("aria-invalid", "false");
    await user.click(screen.getByRole("button", { name: "Save" }));
    expect(language).toHaveAttribute("aria-invalid", "true");
    expect(language).toHaveAccessibleDescription(/supported language code/);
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
    ["words", "custom_words", { phrase: "Alpha", enabled: true }, { phrase: "Beta", enabled: true }, "Word"],
    ["corrections", "replacements", { from: "Alpha", to: "A", enabled: true }, { from: "Beta", to: "B", enabled: true }, "From"],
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
    await user.click(screen.getByRole("button", { name: /^Delete .*Alpha$/ }));
    await user.click(screen.getByRole("button", { name: /^Edit .*Beta$/ }));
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
    await user.click(screen.getByRole("button", { name: "Edit Beta" }));
    expect(screen.getByLabelText("Word")).toHaveValue("Beta");
    act(() => useWritingSettings.setState((state) => ({ settings: { ...state.settings, custom_words: [beta, alpha] } })));
    expect(screen.queryByLabelText("Word")).not.toBeInTheDocument();
  });

  it.each([
    ["words", "custom_words", { phrase: " Alpha ", enabled: true }, "Word", "alpha", /already exists/],
    ["corrections", "replacements", { from: " Alpha ", to: "A", enabled: true }, "From", "alpha", /already exists/],
    ["snippets", "snippets", { trigger: "insert Alpha", body: "A", language: null, enabled: true, preserve_literal: true }, "Insert", "ALPHA", /already exists/],
  ] as const)("rejects normalized duplicate %s entries", async (kind, key, existing, field, value, message) => {
    vi.mocked(invoke).mockImplementation(async (command) => command === "get_writing_settings" ? { ...defaultWritingSettings, [key]: [existing] } : undefined);
    const user = userEvent.setup();
    render(<DictionarySection />);
    await waitFor(() => expect(screen.getByRole("button", { name: "Add word" })).toBeEnabled());
    if (kind !== "words") await user.click(screen.getByRole("tab", { name: new RegExp(`^${kind}`, "i") }));
    await user.click(screen.getByRole("button", { name: kind === "words" ? "Add word" : kind === "corrections" ? "Add rule" : "Add saved text" }));
    await user.type(screen.getByLabelText(field), value);
    if (kind === "corrections") await user.type(screen.getByLabelText("To"), "B");
    if (kind === "snippets") await user.type(screen.getByLabelText("Text to insert"), "B");
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Save" }));
    expect(screen.getByRole("alert")).toHaveTextContent(message);
    expect(useWritingSettings.getState().settings[key]).toHaveLength(1);
  });

  it("rejects whitespace-only words and shows the inline error", async () => {
    const user = userEvent.setup();
    await ready();
    await user.click(screen.getByRole("button", { name: "Add word" }));
    await user.type(screen.getByLabelText("Word"), "   {Enter}");
    expect(screen.getByRole("alert")).toHaveTextContent("Enter a word or phrase.");
    expect(useWritingSettings.getState().settings.custom_words).toEqual([]);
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
    await user.click(screen.getByRole("button", { name: "Save" }));
    expect(screen.getByRole("alert")).toHaveTextContent(/already exists/);
    await user.selectOptions(screen.getByLabelText("Language"), "de");
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
    await user.selectOptions(screen.getByLabelText("Language"), "en");
    expect(screen.getByRole("alert")).toHaveTextContent(/already exists/);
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

it("keeps long word lists above the fold behind a Show all toggle", async () => {
  const words = Array.from({ length: 9 }, (_, index) => ({
    phrase: `Word ${index + 1}`,
    spoken_form: null,
    language: null,
    enabled: true,
  }));
  vi.mocked(invoke).mockImplementation(async (command) =>
    command === "get_writing_settings" ? { ...defaultWritingSettings, custom_words: words } : undefined,
  );
  const user = userEvent.setup();
  await ready();
  expect(screen.getAllByRole("button", { name: /^Edit / })).toHaveLength(8);
  expect(screen.queryByText("Word 9")).not.toBeInTheDocument();
  await user.click(screen.getByRole("button", { name: "Show all 9" }));
  expect(screen.getAllByRole("button", { name: /^Edit / })).toHaveLength(9);
  expect(screen.getByText("Word 9")).toBeInTheDocument();
  await user.click(screen.getByRole("button", { name: "Show fewer" }));
  expect(screen.getAllByRole("button", { name: /^Edit / })).toHaveLength(8);
});

it("saves a named scope, filters by it and resets usage separately", async () => {
  const user = userEvent.setup();
  await ready();
  await user.click(screen.getByRole("button", { name: "Add word" }));
  await user.type(screen.getByLabelText("Word"), "JEV");
  expect(screen.queryByLabelText("Where it works")).not.toBeInTheDocument();
  await user.click(screen.getByRole("button", { name: /Only in one app or project/ }));
  await user.selectOptions(screen.getByLabelText("Where it works"), "app");
  await user.type(screen.getByLabelText("App name"), " Slack ");
  vi.mocked(invoke).mockImplementation(async (command) =>
    command === "get_vocabulary_usage" ? [{ hit_count: 7, last_used_at: 123 }] : undefined,
  );
  await user.click(screen.getByRole("button", { name: "Save" }));
  expect(await screen.findByText("Used 7 times")).toBeInTheDocument();
  expect(useWritingSettings.getState().settings.custom_words[0]?.scope).toEqual({ kind: "app", app_name: "Slack" });
  expect(within(screen.getByRole("region", { name: "Dictionary" })).getByText("Slack")).toBeInTheDocument();
  expect(document.querySelector('[data-brand="app-slack"]')).toBeInTheDocument();
  await user.selectOptions(screen.getByLabelText("Filter by scope"), "global");
  expect(screen.queryByText("JEV")).not.toBeInTheDocument();
  await user.selectOptions(screen.getByLabelText("Filter by scope"), "app:slack");
  expect(screen.getByText("JEV")).toBeInTheDocument();
  await user.click(screen.getByRole("button", { name: "Word actions" }));
  await user.click(await screen.findByRole("menuitem", { name: "Reset usage" }));
  expect(invoke).toHaveBeenCalledWith("reset_vocabulary_usage");
});

it("creates, displays, filters, edits and resets stale project-scoped words", async () => {
  const user = userEvent.setup();
  await ready();
  await user.click(screen.getByRole("button", { name: "Add word" }));
  await user.type(screen.getByLabelText("Word"), "HyperFrames");
  await user.click(screen.getByRole("button", { name: /Only in one app or project/ }));
  await user.selectOptions(screen.getByLabelText("Where it works"), "project");
  await user.click(screen.getByRole("button", { name: "Save" }));
  expect(screen.getByRole("alert")).toHaveTextContent("Enter a project name.");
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

  await user.click(screen.getByRole("button", { name: "Edit HyperFrames" }));
  await user.clear(screen.getByLabelText("Project name"));
  await user.type(screen.getByLabelText("Project name"), "my-repo");
  await user.click(screen.getByRole("button", { name: "Save" }));
  expect(useWritingSettings.getState().settings.custom_words[0]?.scope).toEqual({
    kind: "project",
    project_name: "my-repo",
  });
  expect(table.getByText("Project: my-repo")).toBeInTheDocument();

  await user.selectOptions(screen.getByLabelText("Filter by scope"), "project:my-repo");
  await user.click(screen.getByRole("button", { name: "Delete HyperFrames" }));
  expect(useWritingSettings.getState().settings.custom_words).toEqual([]);
  expect(screen.queryByLabelText("Filter by scope")).not.toBeInTheDocument();
  expect(screen.getByText(/No words yet/)).toBeInTheDocument();
});

it("puts a deleted word back where it was on Undo, keeping changes made since", async () => {
  const [alpha, beta] = ["Alpha", "Beta"].map((phrase) => ({ phrase, enabled: true }));
  vi.mocked(invoke).mockImplementation(async (command) =>
    command === "get_writing_settings" ? { ...defaultWritingSettings, custom_words: [alpha, beta] } : undefined,
  );
  const user = userEvent.setup();
  await ready();
  await user.click(screen.getByRole("button", { name: "Delete Alpha" }));
  await user.click(screen.getByRole("button", { name: "Add word" }));
  expect(screen.getByLabelText("Word")).toHaveFocus();
  await user.keyboard("Gamma{Enter}");

  const [, options] = vi.mocked(toast).mock.calls[0] as unknown as [string, { action: { onClick: () => void } }];
  act(() => options.action.onClick());

  expect(useWritingSettings.getState().settings.custom_words.map((word) => word.phrase)).toEqual(["Alpha", "Beta", "Gamma"]);
});
