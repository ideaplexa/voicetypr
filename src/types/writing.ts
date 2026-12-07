import type { EnhancementPreset } from "@/types/ai";

export interface AppFormattingRule {
  app_name: string;
  preset: EnhancementPreset;
  /** Whether `preset` applies; Enter after pasting does not depend on it. */
  enabled: boolean;
  /** Press Enter once after a dictation pasted into this app. */
  press_enter: boolean;
}

export interface TextReplacementRule {
  from: string;
  to: string;
  language?: string | null;
  enabled: boolean;
}

export interface CustomWord {
  phrase: string;
  spoken_form?: string | null;
  language?: string | null;
  enabled: boolean;
}

export interface Snippet {
  trigger: string;
  body: string;
  language?: string | null;
  enabled: boolean;
  preserve_literal: boolean;
}

export interface WritingSettings {
  replacements: TextReplacementRule[];
  custom_words: CustomWord[];
  snippets: Snippet[];
  app_formatting_rules: AppFormattingRule[];
  spoken_punctuation: boolean;
  editing_commands: boolean;
}

export type SpokenPunctuationTrigger =
  | "always"
  | "not_between_digits"
  | "phrase_end"
  | "prefix_only";

export interface SpokenPunctuationCommand {
  phrases: string[];
  symbol: string;
  trigger: SpokenPunctuationTrigger;
}

export interface SpokenPunctuationLanguage {
  code: string;
  prefix: string;
  escape: string;
  commands: SpokenPunctuationCommand[];
}

export const defaultWritingSettings: WritingSettings = {
  replacements: [],
  custom_words: [],
  snippets: [],
  app_formatting_rules: [],
  spoken_punctuation: false,
  editing_commands: false,
};

// Only known fields are merged, so old persisted settings that still carry a
// removed `context_policy` field load without error and the stale field is
// dropped on the next save.
export const mergeWritingSettings = (
  partial: Partial<WritingSettings> | WritingSettings,
): WritingSettings => ({
  replacements: partial.replacements ?? defaultWritingSettings.replacements,
  custom_words: partial.custom_words ?? defaultWritingSettings.custom_words,
  snippets: partial.snippets ?? defaultWritingSettings.snippets,
  app_formatting_rules: partial.app_formatting_rules ?? defaultWritingSettings.app_formatting_rules,
  spoken_punctuation: partial.spoken_punctuation ?? defaultWritingSettings.spoken_punctuation,
  editing_commands: partial.editing_commands ?? defaultWritingSettings.editing_commands,
});
