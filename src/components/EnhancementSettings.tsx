import { ArrowRight } from "lucide-react";
import type { ReactNode } from "react";
import { LanguageSelection } from "@/components/LanguageSelection";
import { AppRulesCard } from "@/components/polish/AppRulesCard";
import { IndicOutputField } from "@/components/sections/IndicOutputField";
import { Segmented } from "@/components/settings/settings-ui";
import { shouldShowIndicOutput } from "@/lib/indic-output";
import { presetRequiresAiFormatting, type EnhancementPreset } from "@/types/ai";
import type { WritingSettings } from "@/types/writing";

type ActivePreset = Exclude<EnhancementPreset, "PersonalDictation">;

const STYLE_OPTIONS: ActivePreset[] = ["CleanDictation", "Writing", "Notes", "Message", "Code"];
const STYLE_LABELS: Record<ActivePreset, string> = {
  CleanDictation: "Clean",
  Writing: "Writing",
  Notes: "Notes",
  Message: "Message",
  Code: "Code",
};
const STYLE_EXAMPLES: Record<ActivePreset, [before: string, after: string]> = {
  CleanDictation: ["um so let's ship it tomorrow", "Let's ship it tomorrow."],
  Writing: ["we should maybe launch next week", "We should launch next week."],
  Notes: ["launch next week update docs assign mira", "Launch next week · update docs · assign Mira"],
  Message: ["hey can you send the file", "Hey! Can you send the file?"],
  Code: ["make the button blue", "Set the button color to blue."],
};

interface EnhancementSettingsProps {
  /** PersonalDictation while Polish is off. */
  preset: EnhancementPreset;
  /** The style to show while Polish is off, which turning it on brings back. */
  savedStyle?: EnhancementPreset | null;
  finalTextLanguage: string;
  writingSettings: WritingSettings;
  aiFormattingEnabled: boolean;
  cleanDictationEnabled?: boolean;
  writingSettingsDisabled?: boolean;
  /** The configured provider is off by policy. */
  aiBlocked?: boolean;
  speechLanguage?: string;
  ownPolish?: boolean;
  providerRow?: ReactNode;
  keepWordsRow?: ReactNode;
  nearbyTextRow?: ReactNode;
  onPresetChange: (preset: EnhancementPreset) => void;
  onFinalTextLanguageChange: (language: string) => void;
  onWritingSettingsChange: (patch: Partial<WritingSettings>) => void;
}

/** The calm active Polish surface: provider, style, language, then compact app rules. */
export function EnhancementSettings({
  preset,
  savedStyle,
  finalTextLanguage,
  writingSettings,
  aiFormattingEnabled,
  cleanDictationEnabled = false,
  writingSettingsDisabled = false,
  aiBlocked = false,
  speechLanguage = "auto",
  ownPolish = false,
  providerRow,
  keepWordsRow,
  nearbyTextRow,
  onPresetChange,
  onFinalTextLanguageChange,
  onWritingSettingsChange,
}: EnhancementSettingsProps) {
  const style = preset === "PersonalDictation" ? savedStyle : preset;
  const shownPreset: ActivePreset = !style || style === "PersonalDictation" ? "CleanDictation" : style;
  const polishOff = preset === "PersonalDictation";
  const modeAvailable = (mode: EnhancementPreset): boolean => {
    if (!presetRequiresAiFormatting(mode)) return true;
    if (aiFormattingEnabled) return true;
    return cleanDictationEnabled && mode === "CleanDictation";
  };
  const controlsDisabled = writingSettingsDisabled || polishOff || aiBlocked;
  const showIndic = shouldShowIndicOutput({
    speechLanguage,
    finalTextLanguage,
    indicOutput: writingSettings.indic_output,
  });
  const [before, after] = STYLE_EXAMPLES[shownPreset];

  return (
    <>
      <section className="overflow-hidden rounded-[14px] border border-border bg-card">
        {providerRow}
        <div className="border-t border-border px-4 py-3 first:border-t-0 sm:px-5">
          <div className="flex flex-col gap-3 lg:flex-row lg:items-center lg:justify-between">
            <div className="min-w-0">
              <h2 className="text-[13.5px] font-medium text-foreground">Style</h2>
              <p className="mt-0.5 text-xs text-muted-foreground">Choose how much Polish reshapes your words.</p>
            </div>
            <Segmented
              label="Style"
              value={shownPreset}
              onValueChange={(value) => onPresetChange(value as EnhancementPreset)}
              options={STYLE_OPTIONS.map((mode) => ({
                value: mode,
                label: STYLE_LABELS[mode],
                disabled: controlsDisabled || !modeAvailable(mode),
              }))}
            />
          </div>
          <div className="mt-3 flex min-w-0 items-center gap-2 rounded-[10px] bg-muted/50 px-3 py-2 text-xs leading-5">
            <span className="truncate text-muted-foreground">“{before}”</span>
            <ArrowRight className="size-3.5 shrink-0 text-sage" aria-hidden />
            <span className="truncate font-medium text-foreground">“{after}”</span>
          </div>
        </div>
        {keepWordsRow ? <div className="border-t border-border px-4 sm:px-5">{keepWordsRow}</div> : null}
        <div className="border-t border-border px-4 py-3 sm:px-5">
          <div className="flex flex-col gap-3 sm:flex-row sm:items-center sm:justify-between">
            <div className="min-w-0">
              <h2 className="text-[13.5px] font-medium text-foreground">Final language</h2>
              <p className="mt-0.5 text-xs text-muted-foreground">Keep the language you speak, or write in another language.</p>
            </div>
            <LanguageSelection
              label="Final language"
              value={finalTextLanguage}
              onValueChange={onFinalTextLanguageChange}
              disabled={controlsDisabled}
              sameAsOptionLabel="Same as I speak"
              className="w-full sm:w-48"
            />
          </div>
          {showIndic ? (
            <div className="mt-3">
              <IndicOutputField speechLanguage={speechLanguage} ownPolish={ownPolish} disabled={controlsDisabled} />
            </div>
          ) : null}
        </div>
        {nearbyTextRow ? <div className="border-t border-border px-4 sm:px-5">{nearbyTextRow}</div> : null}
      </section>
      <AppRulesCard
        rules={writingSettings.app_formatting_rules}
        disabled={writingSettingsDisabled}
        onWritingSettingsChange={onWritingSettingsChange}
        modeAvailable={modeAvailable}
      />
    </>
  );
}
