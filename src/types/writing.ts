import type { EnhancementPreset } from "@/types/ai";

export type AppDeliveryMode = "text" | "audio_clip";

const MAX_URL_BYTES = 4096;

const hasWhitespaceOrControl = (value: string): boolean =>
  Array.from(value).some((char) => char.trim() === "" || char.charCodeAt(0) <= 31 || char.charCodeAt(0) === 127);

/** Fail-closed authority parser mirroring the Rust host extractor: ASCII DNS names only. */
const authorityHost = (raw: string): string | null => {
  if (!raw || raw.length > MAX_URL_BYTES || hasWhitespaceOrControl(raw)) return null;
  const schemeEnd = raw.indexOf(":");
  if (schemeEnd <= 0) return null;
  const scheme = raw.slice(0, schemeEnd);
  if (!/^[A-Za-z][A-Za-z0-9+.-]*$/.test(scheme)) return null;
  const lowerScheme = scheme.toLowerCase();
  if (lowerScheme !== "http" && lowerScheme !== "https") return null;
  const rest = raw.slice(schemeEnd + 1);
  if (!rest.startsWith("//")) return null;
  const afterSlashes = rest.slice(2);
  const endMatch = afterSlashes.search(/[/?#]/);
  const authority = afterSlashes.slice(0, endMatch === -1 ? afterSlashes.length : endMatch);
  if (!authority || authority.includes("\\")) return null;
  const hostPort = authority.includes("@") ? authority.slice(authority.lastIndexOf("@") + 1) : authority;
  if (!hostPort || hostPort.includes("[") || hostPort.includes("]")) return null;
  let host = hostPort;
  const colon = hostPort.indexOf(":");
  if (colon !== -1) {
    host = hostPort.slice(0, colon);
    const port = hostPort.slice(colon + 1);
    if (!port || port.length > 5 || !/^[0-9]+$/.test(port)) return null;
  }
  if (!host || !/^[A-Za-z0-9.-]+$/.test(host)) return null;
  host = host.replace(/\.$/, "");
  if (!host || host.startsWith(".") || host.endsWith(".") || host.includes("..")) return null;
  const lower = host.toLowerCase();
  if (/^[0-9.]+$/.test(lower)) return null;
  const labels = lower.split(".");
  if (labels.some((label) => !label || label.startsWith("-") || label.endsWith("-") || label.startsWith("xn--"))) {
    return null;
  }
  return lower;
};

/** Normalize a typed bare domain or pasted HTTP(S) URL to its clean lowercase host. */
export const normalizeDomainTarget = (raw: string): string | null => {
  const input = raw.trim();
  if (!input || hasWhitespaceOrControl(input)) return null;
  const host = authorityHost(input.includes("://") ? input : `https://${input}`);
  if (!host) return null;
  const clean = host.replace(/^www\./, "");
  return clean.includes(".") && clean.length <= 253 ? clean : null;
};

/** Whether free-form target text is URL-shaped and therefore unsafe to keep as a raw app name. */
export const looksLikeUrl = (raw: string): boolean => {
  const trimmed = raw.trim();
  const lower = trimmed.toLowerCase();
  return trimmed.includes("://") || /[?#/]/.test(trimmed) || lower.startsWith("http:") || lower.startsWith("https:");
};

/** Clean a user-selected app or website target without turning app names into domains. */
export const normalizeAppOrSiteTarget = (raw: string): string => {
  const trimmed = raw.trim();
  if (!trimmed) return "";
  const domain = normalizeDomainTarget(trimmed);
  if (domain) return domain;
  if (looksLikeUrl(trimmed)) return "";
  return Array.from(trimmed).slice(0, 160).join("");
};

/** Absent on rules saved before it existed, which keep their old meaning. */
export type AppRuleStyleMode = "automatic" | "custom";

export interface AppFormattingRule {
  app_name: string;
  /** Unused while automatic, but still saved so older versions can read the rule. */
  preset: EnhancementPreset;
  style_mode?: AppRuleStyleMode;
  /** Whether `preset` applies; Enter after pasting does not depend on it. */
  enabled: boolean;
  /** Press Enter once after a dictation pasted into this app. */
  press_enter: boolean;
  /** What a dictation into this app delivers. Missing legacy values mean text. */
  delivery_mode: AppDeliveryMode;
}

export const normalizeAppFormattingRule = (rule: Partial<AppFormattingRule>): AppFormattingRule => {
  const appName = normalizeAppOrSiteTarget(rule.app_name ?? "");
  return {
    app_name: appName,
    preset: rule.preset ?? "PersonalDictation",
    ...(rule.style_mode === "automatic" || rule.style_mode === "custom" ? { style_mode: rule.style_mode } : {}),
    enabled: rule.enabled ?? true,
    press_enter: rule.press_enter ?? false,
    delivery_mode: normalizeDomainTarget(appName) ? "text" : rule.delivery_mode === "audio_clip" ? "audio_clip" : "text",
  };
};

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

export type AgentNoteFrequency = "once_per_session" | "every_dictation";

/** The opt-in line that may open a dictation into an AI app or website. */
export interface AgentNote {
  enabled: boolean;
  line: string;
  frequency: AgentNoteFrequency;
  use_default_ai_apps: boolean;
  targets: string[];
}

export const DEFAULT_AGENT_NOTE_LINE =
  "Dictated by voice, so a few words may be mis-heard. If something looks off, ask me.";

export const normalizeAgentNote = (note?: Partial<AgentNote>): AgentNote => {
  const seen = new Set<string>();
  const targets = (note?.targets ?? [])
    .map(normalizeAppOrSiteTarget)
    .filter((target) => {
      if (!target) return false;
      const key = target.toLowerCase();
      if (seen.has(key)) return false;
      seen.add(key);
      return true;
    })
    .slice(0, 50);
  return {
    enabled: note?.enabled ?? false,
    line: note?.line ?? DEFAULT_AGENT_NOTE_LINE,
    frequency: note?.frequency === "every_dictation" ? "every_dictation" : "once_per_session",
    use_default_ai_apps: note?.use_default_ai_apps ?? true,
    targets,
  };
};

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
  agent_note: normalizeAgentNote(),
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
  agent_note: normalizeAgentNote(partial.agent_note),
});
