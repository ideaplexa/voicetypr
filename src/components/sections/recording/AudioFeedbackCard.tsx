import { SettingsCard, SettingRow } from "@/components/settings/settings-ui";
import { Switch } from "@/components/settings/SettingsSwitch";
import { useSettings } from "@/contexts/SettingsContext";

interface SoundRowProps {
  compact?: boolean;
}

export function AudioFeedbackDetailRows({ compact = false }: SoundRowProps) {
  const { settings, updateSettings } = useSettings();
  if (!settings) return null;

  const rows = [
    {
      key: "recording" as const,
      title: "Recording started",
      description: "A soft blip confirms the mic is live.",
      id: "sound-on-recording",
      checked: settings.play_sound_on_recording ?? true,
      update: (checked: boolean) => void updateSettings({ play_sound_on_recording: checked }),
    },
    {
      key: "transcript" as const,
      title: "Transcript ready",
      description: "Plays when the transcript is ready to paste.",
      id: "sound-on-transcription-complete",
      checked: settings.play_sound_on_transcription_complete ?? true,
      update: (checked: boolean) => void updateSettings({ play_sound_on_transcription_complete: checked }),
    },
    {
      key: "paste" as const,
      title: "Paste completed",
      description: "Confirms text was pasted at the cursor.",
      id: "sound-on-paste-success",
      checked: settings.play_sound_on_paste_success ?? true,
      update: (checked: boolean) => void updateSettings({ play_sound_on_paste_success: checked }),
    },
  ];

  return (
    <>
      {rows.map((row) => (
        <SettingRow
          key={row.key}
          title={row.title}
          htmlFor={row.id}
          description={compact ? undefined : row.description}
          className={compact ? "py-2.5" : undefined}
          control={
            <Switch
              id={row.id}
              checked={row.checked}
              onCheckedChange={row.update}
            />
          }
        />
      ))}
    </>
  );
}

export function AudioFeedbackCard() {
  return (
    <SettingsCard compact title="Sounds" className="px-5 py-2">
      <AudioFeedbackDetailRows />
    </SettingsCard>
  );
}
