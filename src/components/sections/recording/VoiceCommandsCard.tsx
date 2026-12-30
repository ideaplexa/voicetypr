import { useEffect } from "react";
import { ChevronDown } from "lucide-react";
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from "@/components/ui/collapsible";
import { SpokenPunctuationField } from "@/components/polish/SpokenPunctuationField";
import { SettingRow, SettingsCard } from "@/components/settings/settings-ui";
import { Switch } from "@/components/settings/SettingsSwitch";
import { isMacOS } from "@/lib/platform";
import { useWritingSettings } from "@/state/writingSettings";

const INLINE_EDITS: [say: string, does: string][] = [
  ["scratch that", "Removes what you just said, back to the start of the sentence"],
  ["delete last word", "Removes the word before it"],
  ["delete last sentence", "Removes the sentence before it"],
  ["new line, new paragraph", "Adds the break"],
];

const COMMANDS: [say: string, does: string][] = [
  ["new line", "Starts a new line"],
  ["new paragraph", "Starts a new paragraph"],
  ["undo that", "Undoes the last change"],
  ["delete that", "Undoes the dictation you just made, if you haven't typed or switched windows since"],
  ["select all", "Selects everything in the field"],
  ["send", `Presses ${isMacOS ? "Return" : "Enter"} to send`],
];

function CommandTable({ caption, rows }: { caption: string; rows: [say: string, does: string][] }) {
  return (
    <table className="mb-3 mt-1 w-full text-left text-xs">
      <caption className="pb-1 text-left font-medium">{caption}</caption>
      <thead className="text-muted-foreground">
        <tr>
          <th className="py-1 pr-3 font-medium">Say</th>
          <th className="py-1 font-medium">Does</th>
        </tr>
      </thead>
      <tbody>
        {rows.map(([say, does]) => (
          <tr key={say} className="border-t border-border/60 align-top">
            <td className="py-1.5 pr-3">{say}</td>
            <td className="py-1.5 text-muted-foreground">{does}</td>
          </tr>
        ))}
      </tbody>
    </table>
  );
}

export function VoiceCommandsCard() {
  const settings = useWritingSettings((state) => state.settings);
  const loaded = useWritingSettings((state) => state.loaded);
  const load = useWritingSettings((state) => state.load);
  const update = useWritingSettings((state) => state.update);

  useEffect(() => {
    if (!loaded) void load();
  }, [loaded, load]);

  return (
    <SettingsCard compact title="Things you can say" className="px-5 py-2">
      <SettingRow
        title="Voice commands & editing"
        description="Say a command on its own, or fix a sentence as you go with “scratch that”. Works with or without Polish."
        control={
          <Switch
            aria-label="Voice commands & editing"
            checked={settings.editing_commands}
            disabled={!loaded}
            onCheckedChange={(editing_commands) => update({ editing_commands })}
          />
        }
      />
      <Collapsible>
        <CollapsibleTrigger className="flex items-center gap-1 pb-3 text-xs font-medium text-muted-foreground hover:text-foreground [&[aria-expanded=true]>svg]:rotate-180">
          Show voice commands
          <ChevronDown className="size-3.5" aria-hidden />
        </CollapsibleTrigger>
        <CollapsibleContent>
          <CommandTable caption="On their own" rows={COMMANDS} />
          <CommandTable caption="Inside a sentence" rows={INLINE_EDITS} />
          <p className="mb-3 text-xs text-muted-foreground">
            Say “literal” first to type the words instead, for example “literal send”.
          </p>
        </CollapsibleContent>
      </Collapsible>
      <div className="border-t border-border">
        <SpokenPunctuationField
          enabled={settings.spoken_punctuation}
          disabled={!loaded}
          onChange={(spoken_punctuation) => update({ spoken_punctuation })}
        />
      </div>
    </SettingsCard>
  );
}
