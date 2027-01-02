import { Spinner } from "@/components/ui/spinner";
import { cn } from "@/lib/utils";
import type { ReactNode } from "react";

export type ActiveSourceStatus = "ready" | "loading" | "failed" | "choose" | "blocked";

interface ActiveSourceCardProps {
  status: ActiveSourceStatus;
  /** The active source's display name, e.g. "Parakeet V3" or a remote computer's name. */
  name: string;
  /** Plain-English facts, e.g. "Fast · Works offline on this Mac". */
  facts: string;
  /** One cohesive line for assistive tech and tests, e.g. "In use: Parakeet V3 · On this Mac". */
  statusLine: string;
  /** The source's 32 px maker tile, when there is a source. */
  tile?: ReactNode;
}

const BADGES: Record<ActiveSourceStatus, string> = {
  ready: "In use",
  loading: "Loading",
  failed: "Not loaded",
  choose: "Choose a source",
  blocked: "Local model required",
};

/**
 * The header's first cell: what transcribes right now. It takes the whole top
 * row unless a transcription timing cell follows it.
 */
export function ActiveSourceCard({ status, name, facts, statusLine, tile }: ActiveSourceCardProps) {
  return (
    <section
      aria-label="Active transcription source"
      className="flex min-w-0 items-center gap-3 bg-card px-[18px] py-3.5 sm:col-span-2 sm:[&:has(+[data-realtime-cell])]:col-span-1"
    >
      {tile}
      <div className="min-w-0">
        <p role="status" className="sr-only">
          {statusLine}
        </p>
        <p
          className={cn(
            "flex items-center gap-1.5 text-[10.5px] font-semibold uppercase tracking-[0.6px]",
            status === "failed" ? "text-destructive" : "text-muted-foreground",
          )}
        >
          {status === "loading" ? <Spinner className="size-3" aria-hidden /> : null}
          {BADGES[status]}
        </p>
        <p className="mt-1 truncate text-[15px] font-semibold leading-[normal] text-foreground">
          {name}
        </p>
        <p className="mt-0.5 text-xs leading-[normal] text-muted-foreground">{facts}</p>
      </div>
    </section>
  );
}
