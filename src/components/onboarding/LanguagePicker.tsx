import { languages } from "@/components/languages";
import { QuietButton } from "@/components/onboarding/Frame";
import { matchesLanguage, nativeLanguageName } from "@/components/onboarding/languageNames";
import { cn } from "@/lib/utils";
import { Check, Search } from "lucide-react";
import { useState } from "react";

const FIRST = ["en", "es", "fr", "de", "hi", "ja"];
const ORDERED = [
  ...FIRST.flatMap((code) => languages.filter((language) => language.value === code)),
  ...languages.filter((language) => !FIRST.includes(language.value)),
];

/** The searchable spoken-language list embedded in voice setup. */
export function LanguagePicker({
  language,
  disabled,
  compact = false,
  onLanguageChange,
}: {
  language: string;
  disabled?: boolean;
  compact?: boolean;
  onLanguageChange: (value: string) => void;
}) {
  const [query, setQuery] = useState("");
  const shown = ORDERED.filter((item) => matchesLanguage(item, query));
  return (
    <div className="flex min-w-0 flex-col self-stretch overflow-hidden rounded-[14px] border border-border bg-card">
      <label className="flex h-[50px] shrink-0 items-center gap-3.5 border-b border-border px-[18px]">
        <Search aria-hidden="true" className="size-4 text-text-3" />
        <input
          value={query}
          disabled={disabled}
          onChange={(event) => setQuery(event.target.value)}
          placeholder={`Search ${languages.length} languages`}
          aria-label="Search language"
          className="min-w-0 flex-1 bg-transparent text-[15px] outline-none placeholder:text-muted-foreground"
        />
      </label>
      <div role="listbox" aria-label="Language" className={cn("overflow-y-auto", compact ? "max-h-[220px]" : "max-h-[288px]")}>
        {shown.map((item) => {
          const on = item.value === language;
          const native = nativeLanguageName(item.value);
          return (
            <button
              key={item.value}
              type="button"
              role="option"
              aria-selected={on}
              disabled={disabled}
              onClick={() => onLanguageChange(item.value)}
              className={cn(
                "flex h-12 w-full items-center gap-3.5 border-b border-border px-[18px] text-left text-[15.5px] text-foreground last:border-b-0 disabled:opacity-60",
                on ? "bg-sage-bg font-semibold" : "hover:bg-accent",
              )}
            >
              <span className="min-w-0 flex-1 truncate">{item.label}</span>
              {native ? <span lang={item.value} className="shrink-0 text-sm font-normal text-muted-foreground">{native}</span> : null}
              {on ? <Check aria-hidden="true" className="size-[17px] text-sage" /> : null}
            </button>
          );
        })}
      </div>
      {shown.length === 0 ? (
        <div className="flex flex-col items-center gap-2 px-[18px] py-6 text-center">
          <p role="status" className="text-sm text-muted-foreground">No language matches “{query.trim()}”.</p>
          <QuietButton onClick={() => setQuery("")}>Show all languages</QuietButton>
        </div>
      ) : null}
    </div>
  );
}
