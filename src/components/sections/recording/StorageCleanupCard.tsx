import { Button } from "@/components/settings/SettingsButton";
import { SettingRow, SettingsPaneRow } from "@/components/settings/settings-ui";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";
import { useSettings } from "@/contexts/SettingsContext";
import { recordingAudioDescription, recordingAudioUpdate, recordingAudioValue } from "@/lib/recording-audio-setting";
import { createLogger } from "@/lib/logger";
import type { AppSettings } from "@/types";
import { invoke } from "@tauri-apps/api/core";
import { ask } from "@tauri-apps/plugin-dialog";
import { FolderOpen } from "lucide-react";
import { useEffect, useState } from "react";
import { toast } from "sonner";

const log = createLogger("recording-settings");
const periods = [
  { value: "forever", label: "Keep forever" },
  { value: "7", label: "7 days" },
  { value: "14", label: "14 days" },
  { value: "30", label: "30 days" },
  { value: "90", label: "90 days" },
];

export function StorageCleanupCard({ pane = false }: { pane?: boolean } = {}) {
  const Row = pane ? SettingsPaneRow : SettingRow;
  const { settings, updateSettings, inSaveQueue } = useSettings();
  const [saving, setSaving] = useState(!!inSaveQueue);
  useEffect(() => {
    void inSaveQueue?.(async () => setSaving(false));
  }, [inSaveQueue]);
  if (!settings) return null;
  const audioValue = recordingAudioValue(settings);
  const saveRetention = async (field: "audio" | "history", change: Partial<AppSettings>) => {
    const id = `retention-${field}`;
    setSaving(true);
    try {
      await updateSettings(change, { publishAfterSave: true });
      toast.dismiss(id);
      return true;
    } catch {
      toast.error(`Couldn’t save your ${field} retention setting. Try again in Settings → Privacy & storage.`, {
        id,
        duration: Infinity,
      });
      return false;
    } finally {
      setSaving(false);
    }
  };
  const changeHistoryPeriod = async (value: string) => {
    const days = value === "forever" ? null : parseInt(value, 10);
    const current = settings.transcription_cleanup_days ?? null;
    if (days === current) return;
    // A shorter period deletes dictations that are kept today, so it asks first.
    if (days !== null && (current === null || days < current)) {
      let confirmed = false;
      try {
        confirmed = await ask(
          `Dictations older than ${days} days will be deleted from History. This can't be undone.`,
          {
            title: `Keep history for ${days} days?`,
            kind: "warning",
            okLabel: "Delete older dictations",
            cancelLabel: "Cancel",
          },
        );
      } catch {
        log.error("Failed to ask before shortening history");
        toast.error("Couldn't change how long history is kept. Try again.");
      }
      if (!confirmed) return;
    }
    await saveRetention("history", { transcription_cleanup_days: days });
  };
  return (
    <>
      <Row
        className={pane ? "min-h-[76px]" : undefined}
        title={pane ? "Keep history" : "Transcript history cleanup"}
        description={
          pane
            ? "Automatically remove old transcripts after a set number of days."
            : "Automatically remove old transcript history after a set number of days."
        }
        control={
          <Select
            disabled={saving}
            items={periods}
            value={
              settings.transcription_cleanup_days == null
                ? "forever"
                : String(settings.transcription_cleanup_days)
            }
            onValueChange={(value) => {
              if (value != null) void changeHistoryPeriod(value);
            }}
          >
            <SelectTrigger aria-label="Transcript history cleanup" className="w-40">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {periods.map(({ value, label }) => (
                <SelectItem key={value} value={value}>
                  {label}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        }
      />
      <Row
        className={pane ? "min-h-[60px]" : undefined}
        title={pane ? "Keep audio recordings" : "Save recording audio"}
        description={recordingAudioDescription(audioValue)}
        control={
          <div className="flex flex-wrap items-center gap-2">
            <Select
              disabled={saving}
              items={[{ value: "off", label: "Don't save" }, { value: "failed", label: "Only failed" }, ...periods]}
              value={audioValue}
              onValueChange={async (value) => {
                if (value == null) return;
                if (!(await saveRetention("audio", recordingAudioUpdate(value)))) return;
                if (value !== "off") toast.success(value === "failed" ? "Only failed takes will be saved" : "Recording audio will now be saved");
              }}
            >
              <SelectTrigger aria-label="Save recording audio" className="w-40">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value="off">Don&apos;t save</SelectItem>
                <SelectItem value="failed">Only failed</SelectItem>
                {periods.map(({ value, label }) => (
                  <SelectItem key={value} value={value}>
                    {label}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
            {settings.save_recordings && !pane ? (
              <Button
                type="button"
                variant="outline"
                size="sm"
                onClick={async () => {
                  try {
                    await invoke("open_recordings_folder");
                  } catch {
                    log.error("Failed to open recordings folder");
                    toast.error("Failed to open recordings folder");
                  }
                }}
              >
                <FolderOpen className="size-4" />
                Open folder
              </Button>
            ) : null}
          </div>
        }
      />
    </>
  );
}
