import { invoke } from "@tauri-apps/api/core";
import { toast } from "sonner";
import { create } from "zustand";
import { useWritingSettings } from "@/state/writingSettings";
import { scopeKey } from "@/lib/dictionary-validation";
import type { CustomWord, TermScope, WritingSettings } from "@/types/writing";
import { getErrorMessage } from "@/utils/error";

/** A word the user corrected in History, waiting to be added to the Dictionary. Local only. */
export interface DictionarySuggestion {
  id: string;
  scope?: TermScope;
  heard: string;
  word: string;
  status: "pending" | "accepted" | "dismissed";
}

type Change = {
  apply: Partial<WritingSettings>;
  /** Whether the learned spelling is in the Dictionary, found by its fields so later edits to the row still count. */
  present: (current: WritingSettings) => boolean;
  /** Removes only the learned spelling and keeps any other change made since. */
  undo: (current: WritingSettings) => Partial<WritingSettings>;
};

function learn(settings: WritingSettings, suggestion: DictionarySuggestion): Change | null {
  const { heard, word, scope = { kind: "global" } } = suggestion;
  const matches = (entry: CustomWord) =>
    scopeKey(entry.scope) === scopeKey(scope) &&
    entry.phrase.trim().toLowerCase() === word.trim().toLowerCase();
  const existing = settings.custom_words.find(matches);
  // Never create a global correction to work around an existing scoped alias.
  if (existing?.spoken_form || existing?.language) return null;
  const source = existing?.source ?? "learned";
  const learned = (entry: CustomWord) =>
    matches(entry) && entry.source === source && entry.spoken_form === heard;
  const added: CustomWord = {
    ...existing, phrase: word, spoken_form: heard, language: null,
    enabled: true, source, scope,
  };
  return {
    apply: {
      custom_words: existing
        ? settings.custom_words.map((entry) => entry === existing ? added : entry)
        : [...settings.custom_words, added],
    },
    present: (current) => current.custom_words.some(learned),
    undo: (current) => ({
      custom_words: existing
        ? current.custom_words.map((entry) => learned(entry) ? existing : entry)
        : current.custom_words.filter((entry) => !learned(entry)),
    }),
  };
}

type DictionarySuggestionsState = {
  suggestions: DictionarySuggestion[];
  busy: ReadonlySet<string>;
  load: () => Promise<void>;
  offer: (offered: DictionarySuggestion[]) => void;
  accept: (suggestion: DictionarySuggestion) => Promise<void>;
  dismiss: (suggestion: DictionarySuggestion) => Promise<void>;
};

export const useDictionarySuggestions = create<DictionarySuggestionsState>((set, get) => {
  const begin = (id: string): boolean => {
    if (get().busy.has(id)) return false;
    const busy = new Set(get().busy);
    busy.add(id);
    set({ busy });
    return true;
  };
  const end = (id: string): void => {
    const busy = new Set(get().busy);
    busy.delete(id);
    set({ busy });
  };
  const setStatus = async (
    suggestion: DictionarySuggestion,
    status: DictionarySuggestion["status"],
  ) => {
    await invoke("set_dictionary_suggestion_status", { id: suggestion.id, status });
    const others = get().suggestions.filter((entry) => entry.id !== suggestion.id);
    set({
      suggestions: status === "pending" ? [...others, { ...suggestion, status }] : others,
    });
  };
  // `revert` runs under the same guard, so a skipped Undo changes nothing.
  const restore = async (suggestion: DictionarySuggestion, revert?: () => void) => {
    if (!begin(suggestion.id)) return;
    try {
      revert?.();
      await setStatus(suggestion, "pending");
    } catch (error) {
      toast.error(getErrorMessage(error, "Couldn't restore the suggestion"));
    } finally {
      end(suggestion.id);
    }
  };

  return {
    suggestions: [],
    busy: new Set<string>(),
    load: async () => {
      try {
        set({
          suggestions: (await invoke<DictionarySuggestion[]>("list_dictionary_suggestions")) ?? [],
        });
      } catch {
        // Suggestions are optional: the Dictionary works without them.
      }
    },
    offer: (offered) => {
      const known = new Set(get().suggestions.map((entry) => entry.id));
      set({
        suggestions: [...get().suggestions, ...offered.filter((entry) => !known.has(entry.id))],
      });
    },
    accept: async (suggestion) => {
      if (!begin(suggestion.id)) return;
      try {
        const writing = useWritingSettings.getState();
        if (!(await writing.load())) {
          toast.error("Couldn't open your Dictionary");
          return;
        }
        const change = learn(useWritingSettings.getState().settings, suggestion);
        if (!change) {
          toast.error("This word already has a spoken form or language. Edit it in Dictionary.");
          return;
        }
        writing.update(change.apply);
        await writing.flush();
        if (!change.present(useWritingSettings.getState().settings)) return;
        try {
          await setStatus(suggestion, "accepted");
        } catch (error) {
          writing.update(change.undo(useWritingSettings.getState().settings));
          toast.error(getErrorMessage(error, "Couldn't add the word"));
          return;
        }
        toast.success(`Added “${suggestion.word}” to your Dictionary`, {
          action: {
            label: "Undo",
            onClick: () =>
              void restore(suggestion, () =>
                writing.update(change.undo(useWritingSettings.getState().settings)),
              ),
          },
        });
      } finally {
        end(suggestion.id);
      }
    },
    dismiss: async (suggestion) => {
      if (!begin(suggestion.id)) return;
      try {
        try {
          await setStatus(suggestion, "dismissed");
        } catch (error) {
          toast.error(getErrorMessage(error, "Couldn't dismiss the suggestion"));
          return;
        }
        toast.success("Suggestion dismissed", {
          action: { label: "Undo", onClick: () => void restore(suggestion) },
        });
      } finally {
        end(suggestion.id);
      }
    },
  };
});
