import { Spinner } from "@/components/ui/spinner";
import { cn } from "@/lib/utils";

export type ActiveSourceStatus = "ready" | "loading" | "failed" | "choose" | "blocked";

interface ActiveSourceCardProps {
  status: ActiveSourceStatus;
  /** The active source's display name, e.g. "Parakeet V3" or a remote computer's name. */
  name: string;
  /** Plain-English facts, e.g. "Fast · Works offline on this Mac". */
  facts: string;
  /** One cohesive line for assistive tech and tests, e.g. "In use: Parakeet V3 · On this Mac". */
  statusLine: string;
}

const BADGES: Record<ActiveSourceStatus, string> = {
  ready: "In use",
  loading: "Loading",
  failed: "Not loaded",
  choose: "Choose a source",
  blocked: "Local model required",
};

/** The calm header card: what transcribes right now, at a glance. */
export function ActiveSourceCard({ status, name, facts, statusLine }: ActiveSourceCardProps) {
  return (
    <section
      aria-label="Active transcription source"
      className="flex min-w-0 flex-1 flex-col justify-center px-[18px] py-3.5"
    >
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
    </section>
  );
}
