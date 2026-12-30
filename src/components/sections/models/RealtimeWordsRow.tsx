import { Switch } from "@/components/settings/SettingsSwitch";
import { Spinner } from "@/components/ui/spinner";
import type { SpeechModelEngine } from "@/types";
import { useRealtimeWords } from "./useRealtimeWords";

/** Real-time words for the active source; rendered only when that source streams. */
export function RealtimeWordsRow({
  engine,
  modelName,
}: {
  engine: SpeechModelEngine;
  modelName: string;
}) {
  const realtime = useRealtimeWords(engine, modelName);
  if (!realtime.streams) return null;
  return (
    <div className="flex items-center justify-between gap-4 border-t border-border px-[18px] py-3 sm:col-span-2">
      <div className="min-w-0">
        <p className="text-[13px] font-medium leading-[normal] text-foreground">Real-time words</p>
        <p className="mt-0.5 text-xs leading-[normal] text-muted-foreground">
          Transcribe while you talk, so final text arrives faster.
        </p>
      </div>
      <span className="flex shrink-0 items-center gap-2">
        {realtime.isActivating ? <Spinner className="size-3" /> : null}
        <Switch
          aria-label="Real-time words"
          checked={realtime.realtimeOn}
          disabled={realtime.isActivating}
          onCheckedChange={(checked) => void realtime.setRealtime(checked)}
        />
      </span>
    </div>
  );
}
