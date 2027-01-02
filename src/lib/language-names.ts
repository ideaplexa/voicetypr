import { languages } from "@/components/languages";

const names = new Map(languages.map((entry) => [entry.value, entry.label]));

/** The language's name in the new language list; Bangla reads as Bangla. */
export function displayLanguageName(code: string) {
  return code === "bn" ? "Bangla" : (names.get(code) ?? code);
}
