import { languages } from "@/components/languages";

/** What speakers call a language themselves, such as "हिन्दी"; null when the system has no name of its own for it. */
function nativeName(code: string): string | null {
  try {
    const name = new Intl.DisplayNames([code], { type: "language", fallback: "none" }).of(code);
    return name && name !== code ? name : null;
  } catch {
    return null;
  }
}

/** Compares names without case or Latin accents, so "francais" finds "français". */
const plain = (text: string) =>
  text.normalize("NFD").replace(/[\u0300-\u036f]/g, "").normalize("NFC").toLowerCase().trim();

const NATIVE = new Map<string, string>();
for (const { value, label } of languages) {
  const native = nativeName(value);
  if (native && plain(native) !== plain(label)) NATIVE.set(value, native);
}

/** The language's own name, when it differs from the English one. */
export const nativeLanguageName = (code: string) => NATIVE.get(code);

export function matchesLanguage(language: { value: string; label: string }, query: string): boolean {
  const wanted = plain(query);
  return plain(language.label).includes(wanted) || plain(NATIVE.get(language.value) ?? "").includes(wanted);
}
