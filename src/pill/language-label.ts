import { displayLanguageName } from "@/lib/language-names";

/** What the pill's language label says: Auto until a language is heard. */
export function pillLanguageLabel(code: string) {
  return code === "auto" ? "Auto" : displayLanguageName(code);
}
