import { beforeEach, describe, expect, it, vi } from "vitest";
import { invoke } from "@tauri-apps/api/core";
import { toast } from "sonner";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
vi.mock("sonner", () => ({ toast: { success: vi.fn(), error: vi.fn(), info: vi.fn() } }));

import { useDictionarySuggestions, type DictionarySuggestion } from "@/state/dictionarySuggestions";
import { useWritingSettings } from "@/state/writingSettings";
import { defaultWritingSettings } from "@/types/writing";

const suggestion: DictionarySuggestion = {
  id: "s1",
  heard: "voice typer",
  word: "Voicetypr",
  status: "pending",
};

const statusCalls = (status: string) =>
  vi.mocked(invoke).mock.calls.filter(
    ([command, args]) =>
      command === "set_dictionary_suggestion_status" &&
      (args as { status?: string }).status === status,
  );

describe("dictionary suggestion in-flight guard", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    useWritingSettings.setState({ settings: defaultWritingSettings, loaded: false });
    useDictionarySuggestions.setState({ suggestions: [suggestion], busy: new Set<string>() });
    vi.mocked(invoke).mockImplementation(async (command) => {
      if (command === "get_writing_settings") return defaultWritingSettings;
      return undefined;
    });
  });

  it("a double-clicked accept learns once and never shows the bogus existing-word error", async () => {
    const { accept } = useDictionarySuggestions.getState();

    await Promise.all([accept(suggestion), accept(suggestion)]);

    expect(useWritingSettings.getState().settings.custom_words).toEqual([
      {
        phrase: "Voicetypr",
        spoken_form: "voice typer",
        language: null,
        enabled: true,
        source: "learned",
        scope: { kind: "global" },
      },
    ]);
    expect(statusCalls("accepted")).toHaveLength(1);
    expect(toast.error).not.toHaveBeenCalled();
    expect(toast.success).toHaveBeenCalledTimes(1);
  });

  it("a double-clicked dismiss sends one status update and one toast", async () => {
    const { dismiss } = useDictionarySuggestions.getState();

    await Promise.all([dismiss(suggestion), dismiss(suggestion)]);

    expect(statusCalls("dismissed")).toHaveLength(1);
    expect(toast.error).not.toHaveBeenCalled();
    expect(toast.success).toHaveBeenCalledTimes(1);
  });

  it("the first action wins when accept and dismiss overlap for the same suggestion", async () => {
    const { accept, dismiss } = useDictionarySuggestions.getState();

    await Promise.all([accept(suggestion), dismiss(suggestion)]);

    expect(statusCalls("accepted")).toHaveLength(1);
    expect(statusCalls("dismissed")).toHaveLength(0);
    expect(toast.error).not.toHaveBeenCalled();
    expect(toast.success).toHaveBeenCalledTimes(1);
  });

  it("a double-clicked Undo restores the suggestion once", async () => {
    await useDictionarySuggestions.getState().dismiss(suggestion);
    const options = vi.mocked(toast.success).mock.calls[0]?.[1] as unknown as {
      action: { onClick: () => void };
    };

    options.action.onClick();
    options.action.onClick();
    await vi.waitFor(() => expect(useDictionarySuggestions.getState().busy.size).toBe(0));

    expect(statusCalls("pending")).toHaveLength(1);
  });
});
