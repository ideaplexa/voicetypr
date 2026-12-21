import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { invoke } from "@tauri-apps/api/core";
import { toast } from "sonner";
import { LearnedToneSetting } from "@/components/polish/LearnedToneSetting";
import {
  useDictionarySuggestions,
  type DictionarySuggestion,
} from "@/state/dictionarySuggestions";
import { useWritingSettings } from "@/state/writingSettings";
import { defaultWritingSettings } from "@/types/writing";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(async () => () => undefined),
}));
vi.mock("sonner", () => ({
  toast: { success: vi.fn(), error: vi.fn(), info: vi.fn() },
}));

const geminiSuggestion: DictionarySuggestion = {
  id: "tone-s1",
  scope: { kind: "app", app_name: "slack" },
  heard: "Jamini",
  word: "Gemini",
  status: "pending",
};

const undoLastToast = () => {
  const options = vi.mocked(toast.success).mock.lastCall?.[1] as
    | { action?: { onClick: () => void } }
    | undefined;
  options?.action?.onClick();
};

beforeEach(() => {
  vi.clearAllMocks();
  useWritingSettings.setState({ settings: defaultWritingSettings, loaded: false });
  useDictionarySuggestions.setState({ suggestions: [] });
});

describe("LearnedToneSetting dictionary suggestions", () => {
  it("offers dictionary fixes returned by record_tone_feedback and supports Add with Undo", async () => {
    const user = userEvent.setup();
    let target: { id: string; app_key: string } | null = {
      id: "42",
      app_key: "slack",
    };
    vi.mocked(invoke).mockImplementation(async (command) => {
      if (command === "list_tone_profiles") {
        return [{ app_key: "slack", sample_count: 1, badges: [] }];
      }
      if (command === "tone_feedback_target") return target;
      if (command === "record_tone_feedback") {
        target = null;
        return [geminiSuggestion];
      }
      if (command === "get_writing_settings") return defaultWritingSettings;
      return null;
    });

    render(
      <LearnedToneSetting enabled keepWords={false} onEnabledChange={vi.fn()} />,
    );

    await user.click(await screen.findByRole("button", { name: "I edited it" }));
    await user.type(
      screen.getByRole("textbox", { name: "Edited dictation" }),
      "ask Gemini to review it",
    );
    await user.click(screen.getByRole("button", { name: "Save feedback" }));

    expect(invoke).toHaveBeenCalledWith("record_tone_feedback", {
      id: "42",
      edited: "ask Gemini to review it",
    });
    expect(useDictionarySuggestions.getState().suggestions).toEqual([
      geminiSuggestion,
    ]);

    const section = within(
      await screen.findByRole("region", { name: "Suggested words" }),
    );
    expect(section.getByText("heard as “Jamini”")).toBeInTheDocument();
    expect(section.getByText("slack")).toBeInTheDocument();

    await user.click(
      section.getByRole("button", { name: "Add Gemini to Dictionary" }),
    );
    await waitFor(() =>
      expect(useWritingSettings.getState().settings.custom_words).toEqual([
        {
          phrase: "Gemini",
          spoken_form: "Jamini",
          language: null,
          enabled: true,
          source: "learned",
          scope: { kind: "app", app_name: "slack" },
        },
      ]),
    );
    expect(invoke).toHaveBeenCalledWith("set_dictionary_suggestion_status", {
      id: "tone-s1",
      status: "accepted",
    });
    expect(toast.success).toHaveBeenCalledWith(
      "Added “Gemini” to your Dictionary",
      expect.anything(),
    );
    expect(
      screen.queryByRole("region", { name: "Suggested words" }),
    ).not.toBeInTheDocument();

    undoLastToast();
    await waitFor(() =>
      expect(useWritingSettings.getState().settings.custom_words).toEqual([]),
    );
    expect(
      await screen.findByRole("region", { name: "Suggested words" }),
    ).toBeInTheDocument();
  });

  it("stays fail-soft when record_tone_feedback returns undefined", async () => {
    const user = userEvent.setup();
    let target: { id: string; app_key: string } | null = {
      id: "7",
      app_key: "slack",
    };
    vi.mocked(invoke).mockImplementation(async (command) => {
      if (command === "list_tone_profiles") return [];
      if (command === "tone_feedback_target") return target;
      if (command === "record_tone_feedback") {
        target = null;
        return undefined;
      }
      return null;
    });

    render(
      <LearnedToneSetting enabled keepWords={false} onEnabledChange={vi.fn()} />,
    );

    await user.click(await screen.findByRole("button", { name: "Kept it" }));
    expect(invoke).toHaveBeenCalledWith("record_tone_feedback", {
      id: "7",
      edited: null,
    });
    await waitFor(() =>
      expect(screen.queryByText("Recent dictation in slack")).not.toBeInTheDocument(),
    );
    expect(
      screen.queryByRole("region", { name: "Suggested words" }),
    ).not.toBeInTheDocument();
    expect(toast.error).not.toHaveBeenCalled();
  });
});
