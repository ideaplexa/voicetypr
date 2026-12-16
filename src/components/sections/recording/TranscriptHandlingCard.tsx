import { SettingsCard, SettingRow } from "@/components/settings/settings-ui";
import { Switch } from "@/components/settings/SettingsSwitch";
import { useSettings } from "@/contexts/SettingsContext";

export function TranscriptHandlingCard() {
  const { settings, updateSettings } = useSettings();
  if (!settings) return null;
  return (
    <>
      <SettingsCard title="Paste automatically" description="Type the text where your cursor is." className="relative rounded-[12px] px-[14px] py-3 [&>div:first-child]:pr-10 [&_h2]:font-medium">
        <div className="absolute right-[14px] top-1/2 -translate-y-1/2 flex justify-end">
          <Switch
            id="auto-paste-transcription"
            aria-label="Paste automatically"
            checked={settings.auto_paste_transcription ?? true}
            onCheckedChange={(checked) =>
              void updateSettings({ auto_paste_transcription: checked })
            }
          />
        </div>
      </SettingsCard>
      <SettingsCard title="Keep in clipboard" description="Also copy it, so you can paste again." className="relative rounded-[12px] px-[14px] py-3 [&>div:first-child]:pr-10 [&_h2]:font-medium">
        <div className="absolute right-[14px] top-1/2 -translate-y-1/2 flex justify-end">
          <Switch
            id="clipboard-retain"
            aria-label="Keep in clipboard"
            checked={settings.keep_transcription_in_clipboard ?? false}
            onCheckedChange={(checked) =>
              void updateSettings({ keep_transcription_in_clipboard: checked })
            }
          />
        </div>
      </SettingsCard>
    </>
  );
}

export function CliDictationRow() {
  const { settings, updateSettings } = useSettings();
  if (!settings) return null;
  return (
    <SettingRow
      title="Start from the command line"
      htmlFor="allow-cli-dictation"
      description="Lets the voicetypr dictate command, Shortcuts and scripts start and stop a dictation."
      control={
        <Switch
          id="allow-cli-dictation"
          checked={settings.allow_cli_dictation ?? false}
          onCheckedChange={(checked) =>
            void updateSettings({ allow_cli_dictation: checked })
          }
        />
      }
    />
  );
}

export function AgentAudioAccessRow() {
  const { settings, updateSettings } = useSettings();
  if (!settings) return null;
  return (
    <SettingRow
      title="Allow agent access to the last saved recording"
      htmlFor="allow-agent-audio-access"
      description="Lets local coding agents retranscribe your latest saved dictation on this device and read the resulting text."
      control={
        <Switch
          id="allow-agent-audio-access"
          checked={settings.allow_agent_audio_access ?? false}
          onCheckedChange={(checked) =>
            void updateSettings({ allow_agent_audio_access: checked })
          }
        />
      }
    />
  );
}

export function PauseMediaRow() {
  const { settings, updateSettings } = useSettings();
  if (!settings) return null;
  return (
    <SettingRow
      title="Pause media during recording"
      htmlFor="pause-media"
      description="Automatically pause playing music or videos while recording."
      control={
        <Switch
          id="pause-media"
          checked={settings.pause_media_during_recording ?? false}
          onCheckedChange={(checked) =>
            void updateSettings({ pause_media_during_recording: checked })
          }
        />
      }
    />
  );
}
