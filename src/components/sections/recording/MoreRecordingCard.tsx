import { ChevronDown } from "lucide-react";
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from "@/components/ui/collapsible";
import { SettingsCard } from "@/components/settings/settings-ui";
import { AgentAudioAccessRow, CliDictationRow } from "./TranscriptHandlingCard";

export function MoreRecordingCard() {
  return (
    <Collapsible>
      <SettingsCard
        compact
        title="More"
        description="Command line and agent access."
        className="px-5 py-2"
        action={
          <CollapsibleTrigger
            aria-label="More recording settings"
            className="rounded-full p-1 text-muted-foreground hover:text-foreground [&[aria-expanded=true]>svg]:rotate-180"
          >
            <ChevronDown className="size-4" aria-hidden />
          </CollapsibleTrigger>
        }
      >
        <CollapsibleContent>
          <div className="pb-2">
            <CliDictationRow />
            <AgentAudioAccessRow />
          </div>
        </CollapsibleContent>
      </SettingsCard>
    </Collapsible>
  );
}
