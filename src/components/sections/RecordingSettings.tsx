import { PageHeader, SettingsPage } from "@/components/settings/settings-ui";
import { useSettings } from "@/contexts/SettingsContext";
import { AfterDictationCard } from "./recording/AfterDictationCard";
import { CaptureControlsCard } from "./recording/CaptureControlsCard";
import { MoreRecordingCard } from "./recording/MoreRecordingCard";
import { RecordingGuideDialog } from "./recording/RecordingGuideDialog";
import { RecordingIndicatorCard } from "./recording/RecordingIndicatorCard";
import { VoiceCommandsCard } from "./recording/VoiceCommandsCard";

export function RecordingSettings() {
  const { settings } = useSettings();
  if (!settings) return null;
  return (
    <SettingsPage className="gap-4">
      <PageHeader
        title="Recording"
        description="Your shortcut, the pill, and what happens after you speak."
        action={<RecordingGuideDialog />}
      />
      <CaptureControlsCard />
      <RecordingIndicatorCard />
      <VoiceCommandsCard />
      <AfterDictationCard />
      <MoreRecordingCard />
    </SettingsPage>
  );
}
