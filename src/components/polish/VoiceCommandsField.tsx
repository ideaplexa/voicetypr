import { ChevronDown } from "lucide-react";
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from "@/components/ui/collapsible";
import {
  Field,
  FieldContent,
  FieldDescription,
  FieldSet,
  FieldTitle,
} from "@/components/ui/field";
import { Switch } from "@/components/ui/switch";
import { isMacOS } from "@/lib/platform";

const COMMANDS: [say: string, does: string][] = [
  ["new line", "Starts a new line"],
  ["new paragraph", "Starts a new paragraph"],
  ["undo that", "Undoes the last change"],
  ["delete that", "Undoes the dictation you just made, if you haven't typed or switched windows since"],
  ["select all", "Selects everything in the field"],
  ["send", `Presses ${isMacOS ? "Return" : "Enter"} to send`],
];

interface VoiceCommandsFieldProps {
  enabled: boolean;
  disabled: boolean;
  onChange: (enabled: boolean) => void;
}

export function VoiceCommandsField({ enabled, disabled, onChange }: VoiceCommandsFieldProps) {
  return (
    <FieldSet className="gap-2 rounded-xl border border-border/60 bg-card p-4">
      <Field orientation="horizontal">
        <FieldContent>
          <FieldTitle>Voice commands</FieldTitle>
          <FieldDescription>
            Say a command on its own to edit or send text. Say “literal” first to type the words,
            for example “literal send”.
          </FieldDescription>
        </FieldContent>
        <Switch
          aria-label="Voice commands"
          checked={enabled}
          disabled={disabled}
          onCheckedChange={onChange}
        />
      </Field>
      <Collapsible>
        <CollapsibleTrigger className="flex items-center gap-1 text-xs font-medium text-muted-foreground hover:text-foreground [&[aria-expanded=true]>svg]:rotate-180">
          Show voice commands
          <ChevronDown className="size-3.5" aria-hidden />
        </CollapsibleTrigger>
        <CollapsibleContent>
          <p className="mt-3 text-xs text-muted-foreground">
            Inside a sentence, commands stay as words. With Spoken punctuation on, “new line”
            and “new paragraph” still insert breaks.
          </p>
          <table className="mt-3 w-full text-left text-xs">
            <thead className="text-muted-foreground">
              <tr>
                <th className="py-1 pr-3 font-medium">Say</th>
                <th className="py-1 font-medium">Does</th>
              </tr>
            </thead>
            <tbody>
              {COMMANDS.map(([say, does]) => (
                <tr key={say} className="border-t border-border/60 align-top">
                  <td className="py-1 pr-3">{say}</td>
                  <td className="py-1 text-muted-foreground">{does}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </CollapsibleContent>
      </Collapsible>
    </FieldSet>
  );
}
