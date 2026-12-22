import { useEffect } from "react";
import { ChevronDown } from "lucide-react";
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from "@/components/ui/collapsible";
import { SettingsCard } from "@/components/settings/settings-ui";
import { Switch } from "@/components/settings/SettingsSwitch";
import { isMacOS } from "@/lib/platform";
import { useWritingSettings } from "@/state/writingSettings";

const COMMANDS: [say: string, does: string][] = [
  ["new line", "Starts a new line"],
  ["new paragraph", "Starts a new paragraph"],
  ["undo that", "Undoes the last change"],
  ["delete that", "Undoes the dictation you just made, if you haven't typed or switched windows since"],
  ["select all", "Selects everything in the field"],
  ["send", `Presses ${isMacOS ? "Return" : "Enter"} to send`],
];

export function VoiceCommandsCard() {
  const settings = useWritingSettings((state) => state.settings);
  const loaded = useWritingSettings((state) => state.loaded);
  const load = useWritingSettings((state) => state.load);
  const update = useWritingSettings((state) => state.update);

  useEffect(() => {
    if (!loaded) void load();
  }, [loaded, load]);

  return (
    <SettingsCard
      compact
      title="Voice commands"
      description="Say “new line”, “undo that” or “send” on its own. Works with or without Polish."
      className="px-5 py-2"
      action={
        <Switch
          aria-label="Voice commands"
          checked={settings.editing_commands}
          disabled={!loaded}
          onCheckedChange={(editing_commands) => update({ editing_commands })}
        />
      }
    >
      <Collapsible>
        <CollapsibleTrigger className="flex items-center gap-1 py-2 text-xs font-medium text-muted-foreground hover:text-foreground [&[aria-expanded=true]>svg]:rotate-180">
          Show voice commands
          <ChevronDown className="size-3.5" aria-hidden />
        </CollapsibleTrigger>
        <CollapsibleContent>
          <table className="mb-3 mt-1 w-full text-left text-xs">
            <thead className="text-muted-foreground">
              <tr>
                <th className="py-1 pr-3 font-medium">Say</th>
                <th className="py-1 font-medium">Does</th>
              </tr>
            </thead>
            <tbody>
              {COMMANDS.map(([say, does]) => (
                <tr key={say} className="border-t border-border/60 align-top">
                  <td className="py-1.5 pr-3">{say}</td>
                  <td className="py-1.5 text-muted-foreground">{does}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </CollapsibleContent>
      </Collapsible>
    </SettingsCard>
  );
}
