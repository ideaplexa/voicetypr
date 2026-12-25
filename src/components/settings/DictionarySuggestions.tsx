import { Sparkles, X } from "lucide-react";
import { Button } from "@/components/settings/SettingsButton";
import { useDictionarySuggestions } from "@/state/dictionarySuggestions";

/** Words the user corrected in History, offered for the Dictionary. `only` narrows the list to the given suggestion ids. */
export function DictionarySuggestions({ only, compact = false }: { only?: string[]; compact?: boolean }) {
  const suggestions = useDictionarySuggestions((state) => state.suggestions);
  const accept = useDictionarySuggestions((state) => state.accept);
  const dismiss = useDictionarySuggestions((state) => state.dismiss);
  const busy = useDictionarySuggestions((state) => state.busy);
  const shown = only ? suggestions.filter((entry) => only.includes(entry.id)) : suggestions;
  if (shown.length === 0) return null;
  if (compact) {
    return (
      <section
        aria-label="Suggested words"
        className="flex flex-wrap items-baseline gap-x-3 gap-y-1.5 rounded-[12px] bg-sage-bg px-4 py-2.5"
      >
        <h2 className="shrink-0 text-[12.5px] font-semibold leading-[normal] text-foreground">
          Suggested from your edits
        </h2>
        <ul className="min-w-0 flex-1 divide-y divide-sage/10">
          {shown.map((suggestion) => (
            <li key={suggestion.id} className="flex flex-wrap items-center gap-x-3 gap-y-1.5 py-1.5 first:pt-0 last:pb-0">
              <p className="min-w-0 flex-1 truncate text-[12.5px] leading-[normal] text-foreground">
                <span className="font-medium">“{suggestion.word}”</span>{" "}
                instead of “{suggestion.heard}”
                {suggestion.scope?.kind === "app" ? <span className="text-muted-foreground"> · {suggestion.scope.app_name}</span> : null}
                {suggestion.scope?.kind === "project" ? <span className="text-muted-foreground"> · Project: {suggestion.scope.project_name}</span> : null}
              </p>
              <Button
                size="sm"
                variant="outline"
                className="h-7 border-border bg-card px-3 text-[12px]"
                aria-label={`Add ${suggestion.word} to Dictionary`}
                disabled={busy.has(suggestion.id)}
                onClick={() => void accept(suggestion)}
              >
                Add
              </Button>
              <Button
                size="icon-sm"
                variant="ghost"
                className="size-7"
                aria-label={`Dismiss ${suggestion.word}`}
                disabled={busy.has(suggestion.id)}
                onClick={() => void dismiss(suggestion)}
              >
                <X className="size-3.5" />
              </Button>
            </li>
          ))}
        </ul>
      </section>
    );
  }
  return (
    <section
      aria-label="Suggested words"
      className="rounded-[14px] border border-border bg-card px-4 py-3"
    >
      <h2 className="inline-flex items-center gap-[6px] text-[10.5px] font-semibold uppercase tracking-[0.5px] text-muted-foreground">
        <Sparkles className="size-3" aria-hidden="true" />
        From your corrections
      </h2>
      <ul className="mt-1 divide-y divide-border">
        {shown.map((suggestion) => (
          <li key={suggestion.id} className="flex flex-wrap items-center gap-x-3 gap-y-1.5 py-2">
            <p className="min-w-56 flex-1 text-[13px] text-foreground">
              <span className="font-medium">{suggestion.word}</span>{" "}
              <span className="text-xs text-muted-foreground">
                {suggestion.heard.toLowerCase() === suggestion.word.toLowerCase()
                  ? `instead of “${suggestion.heard}”`
                  : `heard as “${suggestion.heard}”`}
              </span>
            {suggestion.scope?.kind === "app" && <span className="ml-2 text-xs text-muted-foreground">{suggestion.scope.app_name}</span>}
            {suggestion.scope?.kind === "project" && <span className="ml-2 text-xs text-muted-foreground">Project: {suggestion.scope.project_name}</span>}
            </p>
            <div className="flex gap-1.5">
              <Button
                size="sm"
                aria-label={`Add ${suggestion.word} to Dictionary`}
                disabled={busy.has(suggestion.id)}
                onClick={() => void accept(suggestion)}
              >
                Add to Dictionary
              </Button>
              <Button
                size="sm"
                variant="ghost"
                aria-label={`Dismiss ${suggestion.word}`}
                disabled={busy.has(suggestion.id)}
                onClick={() => void dismiss(suggestion)}
              >
                Dismiss
              </Button>
            </div>
          </li>
        ))}
      </ul>
    </section>
  );
}
