import type { IndicOutputSettings } from "@/types/writing";

const INDIC_LANGUAGE_CODES = new Set(["bn", "hi", "ur"]);

export function isIndicLanguage(language: string | null | undefined): boolean {
  if (!language || language === "same_as_transcript" || language === "auto") return false;
  return INDIC_LANGUAGE_CODES.has(language.toLowerCase().split(/[-_]/)[0]);
}

export function hasNonDefaultIndicOutput(settings: IndicOutputSettings): boolean {
  return Object.values(settings).some((rule) =>
    Object.values(rule).some((value) => value !== "as_recognized"),
  );
}

/**
 * Indic controls are progressive disclosure: show them only when the spoken or
 * final language needs them, or when an existing user already chose something
 * non-default (so a saved choice is never hidden or lost).
 */
export function shouldShowIndicOutput({
  speechLanguage,
  finalTextLanguage,
  indicOutput,
}: {
  speechLanguage: string | null | undefined;
  finalTextLanguage: string | null | undefined;
  indicOutput: IndicOutputSettings;
}): boolean {
  return (
    isIndicLanguage(speechLanguage) ||
    isIndicLanguage(finalTextLanguage) ||
    hasNonDefaultIndicOutput(indicOutput)
  );
}
