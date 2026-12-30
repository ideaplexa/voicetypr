import { SettingRow } from "@/components/settings/settings-ui";
import { Switch } from "@/components/settings/SettingsSwitch";
import { useSettings } from "@/contexts/SettingsContext";

export function AutoPasteRow() {
  const { settings, updateSettings } = useSettings();
  if (!settings) return null;
  return (
    <SettingRow
      title="Paste automatically"
      htmlFor="auto-paste-transcription"
      description="Puts the text where your cursor is."
      control={
        <Switch
          id="auto-paste-transcription"
          checked={settings.auto_paste_transcription ?? true}
          onCheckedChange={(checked) =>
            void updateSettings({ auto_paste_transcription: checked })
          }
        />
      }
    />
  );
}

export function ClipboardRetainRow() {
  const { settings, updateSettings } = useSettings();
  if (!settings) return null;
  // Without pasting, the clipboard is the only place the text can go.
  const alwaysCopied = settings.auto_paste_transcription === false;
  return (
    <SettingRow
      title="Keep in clipboard"
      htmlFor="clipboard-retain"
      description={
        alwaysCopied
          ? "Text is always copied while Paste automatically is off."
          : "Also copy it, so you can paste again."
      }
      control={
        <Switch
          id="clipboard-retain"
          checked={alwaysCopied || (settings.keep_transcription_in_clipboard ?? false)}
          disabled={alwaysCopied}
          onCheckedChange={(checked) =>
            void updateSettings({ keep_transcription_in_clipboard: checked })
          }
        />
      }
    />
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
