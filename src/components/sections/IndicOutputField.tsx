import { ChevronDown } from "lucide-react";
import { useState } from "react";
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from "@/components/ui/collapsible";
import { Switch } from "@/components/ui/switch";
import { useWritingSettings } from "@/state/writingSettings";
import type { IndicLanguage, IndicOutputRule } from "@/types/writing";

const languages = {
  bn: { label: "Bangla", script: "বাংলা", latin: "Bangla", digits: "০১২৩", mark: "Dari (।)" },
  hi: { label: "Hindi", script: "हिन्दी", latin: "Hindi", digits: "०१२३", mark: "Danda (।)" },
  ur: { label: "Urdu", script: "اردو", latin: "Urdu", digits: "۰۱۲۳", mark: "Urdu stop (۔)" },
};

function Choices<T extends string>({
  label,
  value,
  options,
  onChange,
}: {
  label: string;
  value: T;
  options: [T, string][];
  onChange: (choice: T) => void;
}) {
  return (
    <div role="group" aria-label={label} className="flex flex-wrap gap-1">
      {options.map(([id, name]) => (
        <button
          key={id}
          type="button"
          aria-pressed={id === value}
          onClick={() => onChange(id)}
          className="rounded-md border border-transparent px-2.5 py-1.5 text-xs text-muted-foreground hover:bg-muted aria-pressed:border-border aria-pressed:bg-muted aria-pressed:text-foreground"
        >
          {name}
        </button>
      ))}
    </div>
  );
}

interface Props {
  speechLanguage?: string;
  ownPolish: boolean;
  disabled: boolean;
}

export function IndicOutputField({ speechLanguage, ownPolish, disabled }: Props) {
  const base = speechLanguage?.toLowerCase().split(/[-_]/)[0];
  const active = base === "bn" || base === "hi" || base === "ur" ? base : undefined;
  const [selected, setSelected] = useState<IndicLanguage>("bn");
  const code = active ?? selected;
  const language = languages[code];
  const rule = useWritingSettings((state) => state.settings.indic_output[code]);
  const save = (patch: Partial<IndicOutputRule>) => {
    const { settings, update } = useWritingSettings.getState();
    const current = settings.indic_output;
    update({ indic_output: { ...current, [code]: { ...current[code], ...patch } } });
  };
  return (
    <Collapsible className="rounded-xl border border-border/60 bg-card">
      <CollapsibleTrigger className="group flex w-full items-center justify-between gap-3 p-4 text-left text-sm font-medium">
        Language output
        <span className="ml-auto text-xs font-normal text-muted-foreground">
          {active ? language.label : "Bangla, Hindi, Urdu"}
        </span>
        <ChevronDown className="size-4 group-data-[panel-open]:rotate-180" />
      </CollapsibleTrigger>
      <CollapsibleContent>
        <fieldset disabled={disabled} className="flex min-w-0 flex-col gap-3 px-4 pb-4 text-sm">
          {!active && (
            <Choices<IndicLanguage>
              label="Language"
              value={code}
              onChange={setSelected}
              options={[
                ["bn", "Bangla"],
                ["hi", "Hindi"],
                ["ur", "Urdu"],
              ]}
            />
          )}
          <div className="flex flex-wrap items-center justify-between gap-2">
            Sentence endings
            <Choices<IndicOutputRule["punctuation"]>
              label="Sentence endings"
              value={rule.punctuation}
              options={[
                ["as_recognized", "As recognized"],
                ["native", language.mark],
                ["full_stop", "Full stop (.)"],
              ]}
              onChange={(punctuation) => save({ punctuation })}
            />
          </div>
          <div className="flex flex-wrap items-center justify-between gap-2">
            Numerals
            <Choices<IndicOutputRule["numerals"]>
              label="Numerals"
              value={rule.numerals}
              options={[
                ["as_recognized", "As recognized"],
                ["native", language.script + " (" + language.digits + ")"],
                ["latin", "Latin (0123)"],
              ]}
              onChange={(numerals) => save({ numerals })}
            />
          </div>
          <div className="border-t pt-3 text-xs text-muted-foreground">
            <p className="font-medium">Requires own Polish provider</p>
            {!ownPolish && (
              <p className="mt-1">
                Script and English terms are inactive with Polish off, Built-in Polish or Local
                Light. Your choices stay saved.
              </p>
            )}
          </div>
          <div className="flex flex-wrap items-center justify-between gap-2">
            Script
            <Choices<IndicOutputRule["script"]>
              label="Script"
              value={rule.script}
              options={[
                ["as_recognized", "As recognized"],
                ["native", language.script],
                ["romanized", "Romanized (" + language.latin + ")"],
              ]}
              onChange={(script) => save({ script })}
            />
          </div>
          <label className="flex items-center justify-between gap-2">
            Keep English terms in Latin (API)
            <Switch
              checked={rule.english_terms === "keep_latin"}
              disabled={disabled}
              onCheckedChange={(keep) =>
                save({ english_terms: keep ? "keep_latin" : "as_recognized" })
              }
            />
          </label>
        </fieldset>
      </CollapsibleContent>
    </Collapsible>
  );
}
