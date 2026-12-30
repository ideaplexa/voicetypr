import { useEffect, useRef, useState } from "react";
import type { MouseEvent } from "react";
import { ArrowUpRight, Check, Copy, Sparkles } from "lucide-react";
import { toast } from "sonner";
import { KeyCaps } from "@/components/KeyCaps";
import { RecentRecordingApplicationIcon } from "@/components/sections/RecentRecordingApplicationIcon";
import { sourceIcon, sourceLabel } from "@/components/sections/recentRecordingsHelpers";
import { queueHistoryInspection } from "@/lib/history-inspection";
import { parseHistoryDate } from "@/lib/history-date";
import type { TranscriptionHistory } from "@/types";

function relativeTime(timestamp: Date | string): string {
  const date = parseHistoryDate(timestamp);
  if (!date) return "Recently";
  const minutes = Math.max(0, Math.floor((Date.now() - date.getTime()) / 60000));
  if (minutes < 1) return "just now";
  if (minutes < 60) return `${minutes}m ago`;
  const hours = Math.floor(minutes / 60);
  if (hours < 24) return `${hours}h ago`;
  const days = Math.floor(hours / 24);
  return days === 1 ? "1d ago" : `${days}d ago`;
}

function durationLabel(ms: number | undefined): string | null {
  if (!ms || ms <= 0) return null;
  const seconds = Math.round(ms / 1000);
  if (seconds < 90) return `${Math.max(1, seconds)}s`;
  return `${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, "0")}`;
}

function wordCount(text: string): number {
  return text.trim().split(/\s+/).filter(Boolean).length;
}

/** A voice command deleted every word; the original stays in History. */
function isCleared(item: TranscriptionHistory): boolean {
  return !item.text.trim() && Boolean(item.writing?.pre_edit_text);
}

function facts(item: TranscriptionHistory): string {
  const duration = durationLabel(item.writing?.audio_duration_ms);
  const words = isCleared(item) ? null : `${wordCount(item.text)} words`;
  return [duration, words].filter(Boolean).join(" · ");
}

function destination(item: TranscriptionHistory) {
  const app = item.writing?.context_hint?.app_name;
  return {
    app: app && app !== "Other" ? app : null,
    label: app && app !== "Other" ? app : sourceLabel(item.writing?.source),
  };
}

function SkeletonRows() {
  return (
    <div aria-label="Loading recent dictations" className="divide-y divide-border">
      {[0, 1, 2].map((row) => (
        <div key={row} className="flex gap-3 px-5 py-4">
          <div className="size-8 animate-pulse rounded-[8px] bg-muted" />
          <div className="flex-1 space-y-2 pt-0.5">
            <div className="h-3 w-36 animate-pulse rounded bg-muted" />
            <div className="h-3 w-full animate-pulse rounded bg-muted" />
            <div className="h-3 w-2/3 animate-pulse rounded bg-muted" />
          </div>
        </div>
      ))}
    </div>
  );
}

export function RecentDictations({
  history,
  totalCount,
  isLoading,
  loadError = null,
  onRetry,
  shortcutCaps,
  onOpenHistory,
}: {
  history: TranscriptionHistory[];
  totalCount: number;
  isLoading: boolean;
  loadError?: string | null;
  onRetry?: () => void;
  shortcutCaps: string[];
  onOpenHistory?: () => void;
}) {
  const [copiedId, setCopiedId] = useState<string | null>(null);
  const copiedTimer = useRef<number | null>(null);
  useEffect(() => () => {
    if (copiedTimer.current !== null) window.clearTimeout(copiedTimer.current);
  }, []);

  const items = history
    .filter((item) => item.status !== "failed" && item.status !== "in_progress")
    .slice(0, 4);

  const open = (item: TranscriptionHistory) => {
    queueHistoryInspection(item.id);
    onOpenHistory?.();
  };
  const copy = (event: MouseEvent, item: TranscriptionHistory) => {
    event.stopPropagation();
    if (!navigator.clipboard?.writeText) {
      toast.error("Couldn't copy that dictation.");
      return;
    }
    void navigator.clipboard.writeText(item.text)
      .then(() => {
        setCopiedId(item.id);
        if (copiedTimer.current !== null) window.clearTimeout(copiedTimer.current);
        copiedTimer.current = window.setTimeout(() => setCopiedId(null), 1600);
      })
      .catch(() => toast.error("Couldn't copy that dictation."));
  };

  return (
    <section aria-labelledby="recent-dictations-title" className="overflow-hidden rounded-[14px] border border-border bg-card shadow-2xs">
      <div className="flex items-center gap-3 px-5 pt-4 pb-3">
        <h2 id="recent-dictations-title" className="flex-1 text-[15px] font-semibold leading-[normal] text-foreground">
          Recent dictations
        </h2>
        {totalCount > items.length ? (
          <button
            type="button"
            onClick={onOpenHistory}
            className="inline-flex items-center gap-1 rounded-[7px] text-[12.5px] font-medium text-sage hover:underline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-ring"
          >
            View history <ArrowUpRight aria-hidden className="size-[15px] text-muted-foreground" />
          </button>
        ) : null}
      </div>
      {isLoading ? <SkeletonRows /> : items.length === 0 && loadError ? (
        <div role="alert" className="flex flex-wrap items-center justify-center gap-x-2 px-5 pb-6 pt-1 text-[13.5px]">
          <p className="text-foreground">Couldn&apos;t load history</p>
          <button
            type="button"
            onClick={onRetry}
            className="rounded-[7px] font-medium text-sage hover:underline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-ring"
          >
            Try again
          </button>
        </div>
      ) : items.length === 0 ? (
        <div className="px-5 pb-6 pt-1 text-center">
          <p className="text-[13.5px] font-medium text-foreground">No dictations yet</p>
          <p className="mx-auto mt-1.5 max-w-md text-[12.5px] leading-[normal] text-muted-foreground">
            Use <KeyCaps caps={shortcutCaps} /> and say what's on your mind. Your latest words will appear here.
          </p>
        </div>
      ) : (
        <div className="divide-y divide-border px-2 pb-2">
          {items.map((item, index) => {
            const target = destination(item);
            const SourceIcon = sourceIcon(item.writing?.source);
            const copied = copiedId === item.id;
            const cleared = isCleared(item);
            return (
              <article
                key={item.id}
                onClick={() => open(item)}
                className={`group flex cursor-pointer gap-3 rounded-[12px] px-3 py-3.5 transition-colors hover:bg-muted/70 ${index === 0 ? "bg-muted/55" : ""}`}
              >
                <span className="pt-0.5">
                  {target.app ? (
                    <RecentRecordingApplicationIcon
                      appName={target.app}
                      processPath={item.writing?.context_hint?.process_path}
                      size={8}
                    />
                  ) : (
                    <span className="grid size-8 place-items-center rounded-[8px] border border-border bg-muted text-muted-foreground shadow-2xs">
                      <SourceIcon aria-hidden className="size-4" />
                    </span>
                  )}
                </span>
                <div className="min-w-0 flex-1">
                  <div className="flex min-h-7 flex-wrap items-center gap-x-2.5 gap-y-1">
                    <h3 className="text-[13.5px] font-semibold leading-[normal] text-foreground">{target.label}</h3>
                    <time className="text-[12.5px] leading-[normal] text-muted-foreground" dateTime={parseHistoryDate(item.timestamp)?.toISOString()}>
                      {relativeTime(item.timestamp)}
                    </time>
                    {item.writing?.ai_applied ? (
                      <span className="inline-flex items-center gap-1 rounded-full bg-sage-bg px-2 py-[3px] text-[11px] font-medium leading-[normal] text-sage">
                        <Sparkles aria-hidden className="size-2.5" /> Polished
                      </span>
                    ) : null}
                    <span className="ml-auto flex items-center gap-1.5">
                      {cleared ? null : (
                        <button
                          type="button"
                          aria-label={copied ? `Copied dictation from ${target.label}` : `Copy dictation from ${target.label}`}
                          onClick={(event) => copy(event, item)}
                          className="inline-flex h-7 items-center gap-1.5 rounded-[8px] border border-border bg-card px-2.5 text-[12px] font-medium text-foreground opacity-100 shadow-2xs transition-colors hover:bg-secondary focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-ring sm:opacity-0 sm:group-hover:opacity-100 sm:group-focus-within:opacity-100"
                        >
                          {copied ? <Check aria-hidden className="size-[13px] text-sage" /> : <Copy aria-hidden className="size-[13px]" />}
                          {copied ? "Copied" : "Copy"}
                        </button>
                      )}
                      <button
                        type="button"
                        aria-label={`Open dictation from ${target.label} in History`}
                        onClick={(event) => { event.stopPropagation(); open(item); }}
                        className="grid size-7 place-items-center rounded-[8px] border border-border bg-card text-muted-foreground opacity-100 shadow-2xs transition-colors hover:bg-secondary hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-ring sm:opacity-0 sm:group-hover:opacity-100 sm:group-focus-within:opacity-100"
                      >
                        <ArrowUpRight aria-hidden className="size-[13px]" />
                      </button>
                      <span className="pl-1 text-[12px] leading-[normal] text-muted-foreground">{facts(item)}</span>
                    </span>
                  </div>
                  <p className="mt-1 line-clamp-3 max-w-[72ch] text-[13.5px] leading-[1.42] text-foreground">
                    {cleared ? <span className="italic text-muted-foreground">Cleared by voice edit</span> : item.text}
                  </p>
                </div>
              </article>
            );
          })}
        </div>
      )}
    </section>
  );
}
