import { AppBrandIcon } from "@/components/icons/BrandMarks";
import { languages } from "@/components/languages";
import type { CustomWord } from "@/types/writing";

export function dictionaryLanguageLabel(value: string | null | undefined): string {
  if (!value) return "Any";
  if (value === "bn") return "Bangla";
  const base = value.split(/[-_]/)[0];
  return languages.find((language) => language.value === base)?.label ?? value;
}

export function WordScopePill({ word }: { word: CustomWord }) {
  if (word.scope?.kind === "app") {
    return (
      <span className="inline-flex items-center gap-1 rounded-full border border-border bg-card px-[7px] py-[2px] text-[11px] font-medium leading-[normal] text-muted-foreground">
        <AppBrandIcon appName={word.scope.app_name} size={4} />
        {word.scope.app_name}
      </span>
    );
  }
  if (word.scope?.kind === "project") {
    return (
      <span className="inline-flex items-center rounded-full bg-muted px-[7px] py-[2px] text-[11px] font-medium leading-[normal] text-muted-foreground">
        Project: {word.scope.project_name}
      </span>
    );
  }
  return null;
}
