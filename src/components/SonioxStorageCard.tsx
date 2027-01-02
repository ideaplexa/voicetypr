import { Button } from "@/components/ui/button";
import { Spinner } from "@/components/ui/spinner";
import { Tooltip, TooltipContent, TooltipTrigger } from "@/components/ui/tooltip";
import { getErrorMessage } from "@/utils/error";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { useCallback, useEffect, useState } from "react";
import { toast } from "sonner";

interface SonioxStorageCounts {
  filesTotal: number;
  transcriptionsTotal: number;
}

interface SonioxCleanupResult {
  deletedTranscriptions: number;
  deletedFiles: number;
  skippedProcessing: number;
  skippedActive: number;
  skippedActiveJobs: number;
  skippedUnknown: number;
  errors: string[];
}

const plural = (count: number, noun: string) => `${count} ${noun}${count === 1 ? "" : "s"}`;

/**
 * Soniox retains every dictation as a stored file + transcription record
 * against org caps (1,000 files / 2,000 transcriptions). Voicetypr deletes
 * each dictation's records automatically after transcription; this control
 * shows account usage and retries cleanup of records created this session.
 */
export function SonioxStorageCard() {
  const [counts, setCounts] = useState<SonioxStorageCounts | null>(null);
  const [countError, setCountError] = useState<string | null>(null);
  const [cleaning, setCleaning] = useState(false);
  const [progress, setProgress] = useState<{ deleted: number; total: number } | null>(null);

  const loadCounts = useCallback(() => {
    return invoke<SonioxStorageCounts>("get_soniox_storage_counts").then(
      (nextCounts) => {
        setCounts(nextCounts);
        setCountError(null);
      },
      (error) => {
        setCounts(null);
        setCountError(error instanceof Error ? error.message : String(error));
      },
    );
  }, []);

  useEffect(() => {
    void loadCounts();
    let disposed = false;
    let unlisten: (() => void) | undefined;
    void listen<{ deleted: number; total: number }>("soniox-cleanup-progress", (event) => {
      if (!disposed) setProgress(event.payload);
    }).then((fn) => {
      if (disposed) fn();
      else unlisten = fn;
    });
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, [loadCounts]);

  const handleCleanup = async () => {
    setCleaning(true);
    setProgress(null);
    try {
      const result = await invoke<SonioxCleanupResult>("cleanup_soniox_storage");
      const deleted = result.deletedTranscriptions + result.deletedFiles;
      const skipped = result.skippedProcessing;
      const protectedRecords = result.skippedActive + result.skippedActiveJobs;
      const notify = result.errors.length > 0 ? toast.warning : toast.success;
      notify(
        `Deleted ${deleted} stored record${deleted === 1 ? "" : "s"}${
          skipped > 0 ? ` (${skipped} still processing)` : ""
        }${
          protectedRecords > 0
            ? ` — ${protectedRecords} protected record${protectedRecords === 1 ? "" : "s"} left untouched (active jobs or referenced files)`
            : ""
        }${
          result.skippedUnknown > 0
            ? ` — ${result.skippedUnknown} unrecognized records left untouched; review them in the Soniox console`
            : ""
        }${result.errors.length > 0 ? ` — ${result.errors.length} failed` : ""}`,
      );
    } catch (error) {
      toast.error(getErrorMessage(error, "Failed to clean up stored files"));
    } finally {
      // A failed/timed-out cleanup can still have deleted records remotely.
      await loadCounts();
      setCleaning(false);
      setProgress(null);
    }
  };

  const usage = counts
    ? `In your account: ${plural(counts.filesTotal, "file")}, ${plural(counts.transcriptionsTotal, "transcript")}.`
    : countError
      ? `Could not read storage usage: ${countError}`
      : "Reading storage usage…";

  return (
    <div
      className="-mt-1.5 flex flex-wrap items-center gap-x-3 gap-y-1 pb-3 pl-14 pr-4"
      data-testid="soniox-storage-footer"
    >
      <p
        className="min-w-0 flex-1 text-xs leading-[normal] text-muted-foreground"
        data-testid="soniox-storage-counts"
      >
        Voicetypr deletes each upload after transcription. {usage}
      </p>
      <Tooltip>
        <TooltipTrigger
          render={
            <Button
              size="sm"
              variant="link"
              className="h-auto shrink-0 px-0 text-xs text-muted-foreground hover:text-foreground"
              onClick={() => void handleCleanup()}
              disabled={cleaning}
            />
          }
        >
          {cleaning ? (
            <>
              <Spinner className="size-3" />
              {progress ? ` ${progress.deleted}/${progress.total}` : " Cleaning…"}
            </>
          ) : (
            "Retry cleanup"
          )}
        </TooltipTrigger>
        <TooltipContent>
          Retries cleanup of records created this session. Soniox automatically deletes async files
          and transcription records after 30 days.
        </TooltipContent>
      </Tooltip>
    </div>
  );
}
