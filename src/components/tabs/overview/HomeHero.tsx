import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { AudioLines } from "lucide-react";
import { KeyCaps } from "@/components/KeyCaps";
import { useTauriEvent } from "@/hooks/useTauriEvent";
import type { RecordingStatePayload } from "@/types";

const BAR_HEIGHTS = [
  12, 32, 28, 9, 27, 15, 14, 16, 51, 51, 13, 59, 52, 13, 17, 32, 48, 12,
  71, 77, 27, 36, 26, 23, 12, 54, 72, 31, 43, 52, 20, 14, 20, 40, 22, 29,
  44, 23, 9, 9, 6, 4, 4,
];

function elapsedLabel(seconds: number) {
  const minutes = Math.floor(seconds / 60);
  return `${minutes}:${String(seconds % 60).padStart(2, "0")}`;
}

function useRecordingClock() {
  const [recording, setRecording] = useState(false);
  const [startedAt, setStartedAt] = useState<number | null>(null);
  const [elapsed, setElapsed] = useState(0);

  useEffect(() => {
    let cancelled = false;
    void invoke<RecordingStatePayload>("get_current_recording_state")
      .then((current) => {
        if (!cancelled && current.state === "recording") {
          setRecording(true);
          setStartedAt(Date.now());
          setElapsed(0);
        }
      })
      .catch(() => undefined);
    return () => { cancelled = true; };
  }, []);

  useTauriEvent<RecordingStatePayload>("recording-state-changed", (payload) => {
    const active = payload.state === "recording";
    setRecording(active);
    if (active) {
      setStartedAt(Date.now());
      setElapsed(0);
    } else {
      setStartedAt(null);
    }
  });

  useEffect(() => {
    if (!recording || startedAt === null) return;
    const tick = () => setElapsed(Math.max(0, Math.floor((Date.now() - startedAt) / 1000)));
    // Nobody sees the clock while the window is hidden, so it stops and catches up on return.
    let timer: number | undefined;
    const sync = () => {
      window.clearInterval(timer);
      timer = undefined;
      if (document.hidden) return;
      tick();
      timer = window.setInterval(tick, 1000);
    };
    sync();
    document.addEventListener("visibilitychange", sync);
    return () => {
      window.clearInterval(timer);
      document.removeEventListener("visibilitychange", sync);
    };
  }, [recording, startedAt]);

  return { recording, elapsed };
}

function Waveform({ active }: { active: boolean }) {
  return (
    <div aria-hidden="true" className="pointer-events-none absolute inset-y-0 right-7 hidden w-[250px] items-center justify-end gap-[3px] @min-[720px]:flex">
      {BAR_HEIGHTS.map((height, index) => {
        const shade = index < 9 ? "bg-sage/10" : index < 19 ? "bg-sage/25" : index < 31 ? "bg-sage/45" : "bg-sage";
        return (
          <span
            key={index}
            className={`w-[3px] rounded-full ${shade} ${active && index % 3 === 0 ? "animate-pulse" : ""}`}
            style={{ height, opacity: index > 37 ? 0.9 - (index - 37) * 0.13 : undefined }}
          />
        );
      })}
    </div>
  );
}

export function HomeHero({ caps, holdToTalk, hybrid = false, statusLabel = null, readyLabel = null, onStatusOpen }: { caps: string[]; holdToTalk: boolean; hybrid?: boolean; statusLabel?: string | null; /** What will turn speech into text, once it can. */ readyLabel?: string | null; onStatusOpen?: () => void }) {
  const { recording, elapsed } = useRecordingClock();
  return (
    <section
      data-pencil-name="Hero Card"
      className="relative min-h-[166px] overflow-hidden rounded-[14px] border border-border bg-gradient-to-br from-card via-card to-sage-bg/35 px-7 py-7 shadow-sm"
    >
      <Waveform active={recording} />
      <div className="relative z-10 flex max-w-[560px] flex-col gap-[13px]">
        <h1 className="flex flex-wrap items-center gap-x-[10px] gap-y-2 text-[26px] font-semibold leading-[normal] tracking-[-0.025em] text-foreground">
          <span>{hybrid ? "Tap or hold" : holdToTalk ? "Hold" : "Press"}</span>
          <KeyCaps caps={caps} size="lg" />
          <span>{hybrid || holdToTalk ? "and speak" : "to start and stop"}</span>
        </h1>
        <p className="text-[13.5px] leading-[normal] text-muted-foreground">
          {hybrid ? "Tap once to start and again to stop, or hold while speaking and release to finish." : holdToTalk
            ? "Let go and your words appear where your cursor is."
            : "Press again and your words appear where your cursor is."}
        </p>
        {statusLabel ? (
          <button
            type="button"
            onClick={onStatusOpen}
            className="inline-flex w-fit items-center gap-2 rounded-full border border-border bg-card/85 px-3 py-[6px] text-[12px] font-medium text-muted-foreground shadow-2xs transition-colors hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-ring"
          >
            <span aria-hidden className="size-[7px] animate-pulse rounded-full bg-sage" />
            {statusLabel}
          </button>
        ) : null}
      </div>
      {recording ? (
        <div className="absolute bottom-6 right-7 z-10 hidden items-center gap-2.5 rounded-full bg-[#121316] py-[7px] pl-[11px] pr-[13px] text-white shadow-lg @min-[720px]:flex">
          <AudioLines aria-hidden className="size-[15px] text-sage" />
          <span aria-hidden className="flex h-4 items-end gap-[2px]">
            {[4, 7, 11, 6, 13, 16, 9, 14, 7, 11, 5, 9, 4].map((height, index) => (
              <span key={index} className={`w-[2px] rounded-full bg-[#8FD1A8] ${index % 2 === 0 ? "animate-pulse" : ""}`} style={{ height }} />
            ))}
          </span>
          <span className="min-w-[29px] text-right font-mono text-[11px] text-white/70" aria-label={`Recording for ${elapsedLabel(elapsed)}`}>
            {elapsedLabel(elapsed)}
          </span>
        </div>
      ) : readyLabel ? (
        <p className="absolute bottom-6 right-7 z-10 hidden max-w-[45%] items-center gap-2 rounded-full border border-border bg-card/90 px-3 py-[6px] text-[12px] font-medium text-muted-foreground shadow-2xs @min-[720px]:flex">
          <span aria-hidden className="size-[7px] shrink-0 rounded-full bg-sage" />
          <span className="truncate">{readyLabel}</span>
        </p>
      ) : null}
    </section>
  );
}
