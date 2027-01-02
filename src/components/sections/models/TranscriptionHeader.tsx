import { LanguageSelection } from "@/components/LanguageSelection";
import { SpokenLanguagesSelection } from "@/components/SpokenLanguagesSelection";
import { Button } from "@/components/settings/SettingsButton";
import type { ReactNode } from "react";
import type { LanguageReadinessRow } from "./languageReadiness";

const PICKER = "h-auto w-full max-w-none justify-between rounded-[10px] bg-muted/40 px-2.5 py-2 text-[13px] leading-[normal]";

function LanguageCell({ title, hint, children }: { title: string; hint: string; children: ReactNode }) {
  return (
    <div className="flex min-w-0 flex-col gap-2.5 bg-card px-[18px] py-3.5">
      <div>
        <p className="text-[13px] font-medium leading-[normal] text-foreground">{title}</p>
        <p className="mt-0.5 text-xs leading-[normal] text-muted-foreground">{hint}</p>
      </div>
      {children}
    </div>
  );
}

/**
 * The 2×2 card above the source tabs: the source in use and Realtime words,
 * then the language being dictated and the others the user speaks.
 */
export function TranscriptionHeader({
  source,
  realtime,
  language,
  spokenLanguages,
  lockedLanguage,
  supportedLanguages,
  disabled,
  saving,
  onLanguageChange,
  onSpokenChange,
  readiness,
  onGetPack,
}: {
  source: ReactNode;
  realtime: ReactNode;
  language: string;
  spokenLanguages: readonly string[];
  /** The saved dictation language, which stays ticked among the others. Empty while Automatic is on. */
  lockedLanguage: string;
  supportedLanguages?: readonly string[];
  disabled: boolean;
  saving: boolean;
  onLanguageChange: (value: string) => void;
  onSpokenChange: (value: string[]) => void;
  readiness: readonly LanguageReadinessRow[];
  onGetPack: (packId: string) => void;
}) {
  return (
    // The 1 px gap over the border colour draws the dividers, whichever cells exist.
    <div className="grid gap-px overflow-hidden rounded-[14px] border border-border bg-border sm:grid-cols-2">
      {source}
      {realtime}
      <section aria-label="Your languages" className="grid min-w-0 gap-px sm:col-span-2 sm:grid-cols-2">
        <LanguageCell title="Dictating in" hint="The language you're speaking now.">
          <LanguageSelection
            className={PICKER}
            label="Dictating in"
            value={language}
            supportedLanguages={supportedLanguages}
            priorityLanguages={spokenLanguages}
            automatic={spokenLanguages.length >= 2}
            disabled={disabled}
            onValueChange={onLanguageChange}
          />
        </LanguageCell>
        <LanguageCell title="Languages I speak" hint="What transcribes each language.">
          <SpokenLanguagesSelection
            className={PICKER}
            value={spokenLanguages}
            locked={lockedLanguage || undefined}
            disabled={disabled}
            saving={saving}
            onValueChange={onSpokenChange}
          />
          <ul aria-label="Language readiness" className="flex flex-col gap-1.5">
            {readiness.map((row) => (
              <li key={row.code} className="flex flex-wrap items-center gap-x-1.5 gap-y-1 text-xs leading-[normal]">
                <span className="font-medium text-foreground">{row.name}</span>
                <span className="text-muted-foreground">·</span>
                <span className="text-muted-foreground">{row.handler}</span>
                <span className="text-muted-foreground">·</span>
                {row.pack ? (
                  <Button
                    variant="outline"
                    size="sm"
                    className="h-6 rounded-[7px] bg-muted/40 px-2 text-xs text-foreground"
                    disabled={row.pack.downloading}
                    onClick={() => onGetPack(row.pack!.id)}
                  >
                    {row.pack.downloading ? "Downloading…" : `Get ${row.name} · ${row.pack.size}`}
                  </Button>
                ) : (
                  <span className={row.ready ? "text-sage" : "text-muted-foreground"}>
                    {row.ready ? "Ready" : "Not ready"}
                  </span>
                )}
              </li>
            ))}
          </ul>
        </LanguageCell>
      </section>
    </div>
  );
}
