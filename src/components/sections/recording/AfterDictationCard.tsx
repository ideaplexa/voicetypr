import { useEffect } from "react";
import { ChevronDown } from "lucide-react";
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from "@/components/ui/collapsible";
import { SettingsCard } from "@/components/settings/settings-ui";
import { useSettings } from "@/contexts/SettingsContext";
import { useWritingSettings } from "@/state/writingSettings";
import { AgentNoteSetting } from "./AgentNoteSetting";
import { AudioFeedbackDetailRows } from "./AudioFeedbackCard";
import {
  AutoPasteRow,
  ClipboardRetainRow,
  PauseMediaRow,
} from "./TranscriptHandlingCard";

function soundSummary(settings: {
  play_sound_on_recording?: boolean;
  play_sound_on_transcription_complete?: boolean;
  play_sound_on_paste_success?: boolean;
}) {
  const count = [
    settings.play_sound_on_recording ?? true,
    settings.play_sound_on_transcription_complete ?? true,
    settings.play_sound_on_paste_success ?? true,
  ].filter(Boolean).length;
  if (count === 3) return "All on";
  if (count === 0) return "Off";
  return `${count} of 3 on`;
}

export function AfterDictationCard() {
  const { settings } = useSettings();
  const writing = useWritingSettings((state) => state.settings);
  const writingLoaded = useWritingSettings((state) => state.loaded);
  const loadWriting = useWritingSettings((state) => state.load);
  const updateWriting = useWritingSettings((state) => state.update);

  useEffect(() => {
    if (!writingLoaded) void loadWriting();
  }, [writingLoaded, loadWriting]);

  if (!settings) return null;
  const summary = soundSummary(settings);

  return (
    <SettingsCard compact title="After dictation" className="px-5 py-2">
      <AutoPasteRow />
      <ClipboardRetainRow />
      <PauseMediaRow />
      <AgentNoteSetting value={writing.agent_note} disabled={!writingLoaded} onChange={updateWriting} />
      <Collapsible>
        <div className="flex flex-col items-start gap-3 border-t border-border py-3 sm:flex-row sm:items-center sm:gap-5">
          <div className="min-w-0 max-w-[440px]">
            <p className="text-[13.5px] leading-[normal] font-medium text-foreground">Sounds</p>
          </div>
          <div className="flex w-full items-center justify-end gap-3 sm:ml-auto sm:w-auto sm:shrink-0">
            <span className="text-xs text-muted-foreground">{summary}</span>
            <CollapsibleTrigger className="flex items-center gap-1 text-xs font-medium text-sage hover:text-foreground [&[aria-expanded=true]>svg]:rotate-180">
              Customize
              <ChevronDown className="size-3.5" aria-hidden />
            </CollapsibleTrigger>
          </div>
        </div>
        <CollapsibleContent>
          <div className="mb-3 rounded-[10px] bg-muted/45 px-3">
            <AudioFeedbackDetailRows compact />
          </div>
        </CollapsibleContent>
      </Collapsible>
    </SettingsCard>
  );
}
