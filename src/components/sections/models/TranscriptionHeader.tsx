import { LanguageSelection } from "@/components/LanguageSelection";
import { SpokenLanguagesSelection } from "@/components/SpokenLanguagesSelection";
import type { ReactNode } from "react";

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
}: {
  source: ReactNode;
  realtime: ReactNode;
  language: string;
  spokenLanguages: readonly string[];
  /** The saved dictation language, which stays ticked among the others. */
  lockedLanguage: string;
  supportedLanguages?: readonly string[];
  disabled: boolean;
  saving: boolean;
  onLanguageChange: (value: string) => void;
  onSpokenChange: (value: string[]) => void;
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
            disabled={disabled}
            onValueChange={onLanguageChange}
          />
        </LanguageCell>
        <LanguageCell title="Other languages I speak" hint="Used to recommend models.">
          <SpokenLanguagesSelection
            className={PICKER}
            value={spokenLanguages}
            locked={lockedLanguage}
            disabled={disabled}
            saving={saving}
            onValueChange={onSpokenChange}
          />
        </LanguageCell>
      </section>
    </div>
  );
}
