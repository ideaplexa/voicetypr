import { Segmented } from "@/components/settings/settings-ui";
import { Spinner } from "@/components/ui/spinner";
import type { SpeechModelEngine } from "@/types";
import { useRealtimeWords } from "./useRealtimeWords";

const REALTIME_HELP = "Transcribes while you speak so words appear sooner.";
const BATCH_HELP = "Transcribes after you finish speaking for full-sentence context.";

/**
 * When words appear for the active source. Keeps its cell in place for
 * batch-only models so the header layout stays stable.
 */
export function RealtimeWordsRow({
  engine,
  modelName,
}: {
  engine: SpeechModelEngine;
  modelName: string;
}) {
  const realtime = useRealtimeWords(engine, modelName);

  if (realtime.isLoading) {
    return <div data-realtime-cell aria-busy="true" className="bg-card px-[18px] py-3.5" />;
  }

  if (!realtime.streams) {
    return (
      <div data-realtime-cell className="flex flex-col justify-center gap-2 bg-card px-[18px] py-3.5">
        <div className="flex items-center gap-2">
          <p className="text-[13px] font-medium leading-[normal] text-foreground">When words appear</p>
          <span className="rounded-full bg-muted px-2 py-0.5 text-[11px] font-medium leading-[normal] text-muted-foreground">
            Batch only
          </span>
        </div>
        <p className="text-xs leading-[normal] text-muted-foreground">
          This model transcribes after you finish speaking.
        </p>
      </div>
    );
  }

  return (
    <div data-realtime-cell className="flex flex-col justify-center gap-2 bg-card px-[18px] py-3.5">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <p className="text-[13px] font-medium leading-[normal] text-foreground">When words appear</p>
        <span className="flex shrink-0 items-center gap-2">
          {realtime.isActivating ? <Spinner className="size-3" aria-hidden /> : null}
          <Segmented
            label="Realtime or Batch"
            value={realtime.realtimeOn ? "realtime" : "batch"}
            onValueChange={(value) => void realtime.setRealtime(value === "realtime")}
            options={[
              { value: "realtime", label: "Realtime", disabled: realtime.isActivating },
              { value: "batch", label: "Batch", disabled: realtime.isActivating },
            ]}
          />
        </span>
      </div>
      <p className="text-xs leading-[normal] text-muted-foreground">
        {realtime.realtimeOn ? REALTIME_HELP : BATCH_HELP}
      </p>
    </div>
  );
}
