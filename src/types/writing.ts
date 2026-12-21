import type { EnhancementPreset } from "@/types/ai";

export type AppDeliveryMode = "text" | "audio_clip";

export interface AppFormattingRule {
  app_name: string;
  preset: EnhancementPreset;
  /** Whether `preset` applies; Enter after pasting does not depend on it. */
  enabled: boolean;
  /** Press Enter once after a dictation pasted into this app. */
  press_enter: boolean;
  /** What a dictation into this app delivers. Missing legacy values mean text. */
  delivery_mode: AppDeliveryMode;
}

export const normalizeAppFormattingRule = (rule: Partial<AppFormattingRule>): AppFormattingRule => ({
  app_name: rule.app_name ?? "",
  preset: rule.preset ?? "PersonalDictation",
  enabled: rule.enabled ?? true,
  press_enter: rule.press_enter ?? false,
  delivery_mode: rule.delivery_mode === "audio_clip" ? "audio_clip" : "text",
});

export interface TextReplacementRule {
  from: string;
  to: string;
  language?: string | null;
  enabled: boolean;
}

export type TermScope =
  | { kind: "global" }
  | { kind: "app"; app_name: string }
  | { kind: "project"; project_name: string };
export type TermSource = "manual" | "learned" | "imported";
export interface VocabularyUsageEntry {
  hit_count: number;
  last_used_at: number | null;
}

export interface CustomWord {
  scope?: TermScope;
  source?: TermSource;
  usage?: VocabularyUsageEntry;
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

export type IndicLanguage = "bn" | "hi" | "ur";
export type IndicScript = "as_recognized" | "native" | "romanized";
export type IndicPunctuation = "as_recognized" | "native" | "full_stop";
export type IndicNumerals = "as_recognized" | "native" | "latin";
export type IndicEnglishTerms = "as_recognized" | "keep_latin";
export interface IndicOutputRule {
  script: IndicScript;
  punctuation: IndicPunctuation;
  numerals: IndicNumerals;
  english_terms: IndicEnglishTerms;
}
export type IndicOutputSettings = Record<IndicLanguage, IndicOutputRule>;

function outputRule(rule?: Partial<IndicOutputRule>): IndicOutputRule {
  return {
    script: rule?.script === "native" || rule?.script === "romanized" ? rule.script : "as_recognized",
    punctuation: rule?.punctuation === "native" || rule?.punctuation === "full_stop" ? rule.punctuation : "as_recognized",
    numerals: rule?.numerals === "native" || rule?.numerals === "latin" ? rule.numerals : "as_recognized",
    english_terms: rule?.english_terms === "keep_latin" ? "keep_latin" : "as_recognized",
  };
}

export interface WritingSettings {
  indic_output: IndicOutputSettings;
  replacements: TextReplacementRule[];
  custom_words: CustomWord[];
  enabled_dictionary_packs: string[];
  snippets: Snippet[];
  app_formatting_rules: AppFormattingRule[];
  spoken_punctuation: boolean;
  editing_commands: boolean;
  agent_note: AgentNote;
}

/** The opt-in line that may open a dictation into an AI app. */
export interface AgentNote {
  enabled: boolean;
  line: string;
}

export const DEFAULT_AGENT_NOTE_LINE =
  "Dictated by voice, so a few words may be mis-heard. If something looks off, ask me.";

/** The line exactly as it will be added: one line, at most 200 characters, never empty. */
export const agentNoteLine = (line: string): string =>
  Array.from(line.split(/\s+/).filter(Boolean).join(" ")).slice(0, 200).join("") || DEFAULT_AGENT_NOTE_LINE;

export interface DictionaryPack {
  id: string;
  name: string;
  description: string;
  languages: string[];
  term_count: number;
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
  indic_output: { bn: outputRule(), hi: outputRule(), ur: outputRule() },
  replacements: [],
  custom_words: [],
  enabled_dictionary_packs: [],
  snippets: [],
  app_formatting_rules: [],
  spoken_punctuation: false,
  editing_commands: false,
  agent_note: { enabled: false, line: DEFAULT_AGENT_NOTE_LINE },
};

// Only known fields are merged, so old persisted settings that still carry a
// removed `context_policy` field load without error and the stale field is
// dropped on the next save.
export const mergeWritingSettings = (
  partial: Partial<Omit<WritingSettings, "indic_output">> & {
    indic_output?: Partial<Record<IndicLanguage, Partial<IndicOutputRule>>>;
  },
): WritingSettings => ({
  indic_output: {
    bn: outputRule(partial.indic_output?.bn),
    hi: outputRule(partial.indic_output?.hi),
    ur: outputRule(partial.indic_output?.ur),
  },
  replacements: partial.replacements ?? defaultWritingSettings.replacements,
  custom_words: partial.custom_words ?? defaultWritingSettings.custom_words,
  enabled_dictionary_packs:
    partial.enabled_dictionary_packs ?? defaultWritingSettings.enabled_dictionary_packs,
  snippets: partial.snippets ?? defaultWritingSettings.snippets,
  app_formatting_rules: (partial.app_formatting_rules ?? defaultWritingSettings.app_formatting_rules).map(
    normalizeAppFormattingRule,
  ),
  spoken_punctuation: partial.spoken_punctuation ?? defaultWritingSettings.spoken_punctuation,
  editing_commands: partial.editing_commands ?? defaultWritingSettings.editing_commands,
  agent_note: { ...defaultWritingSettings.agent_note, ...partial.agent_note },
});
