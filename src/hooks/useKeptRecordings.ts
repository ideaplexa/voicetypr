import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { useCallback, useEffect, useRef, useState } from "react";
import type { KeptRecording } from "@/lib/home-needs";

const REFRESH_MS = 5_000;

function sameKeptList(prev: KeptRecording[], next: KeptRecording[]): boolean {
  if (prev === next) return true;
  if (prev.length !== next.length) return false;
  for (let i = 0; i < prev.length; i++) {
    const a = prev[i];
    const b = next[i];
    if (
      a.id !== b.id ||
      a.busy !== b.busy ||
      a.retry_ready !== b.retry_ready ||
      a.retry_failed !== b.retry_failed ||
      a.source_changed !== b.source_changed ||
      a.unsaved !== b.unsaved ||
      a.kind !== b.kind ||
      a.engine_short !== b.engine_short ||
      a.alt_engine_id !== b.alt_engine_id ||
      a.alt_engine_short !== b.alt_engine_short ||
      Math.ceil(a.remaining_ms / 60_000) !== Math.ceil(b.remaining_ms / 60_000) ||
      a.delivery_issue !== b.delivery_issue ||
      a.partial?.captured_ms !== b.partial?.captured_ms ||
      a.partial?.disk_full !== b.partial?.disk_full
    ) {
      return false;
    }
  }
  return true;
}

/**
 * Failed dictations whose audio Voicetypr still holds. The backend owns their bounded lifetime,
 * including restart-safe failed takes. Driven by backend events + focus/visibility, with a
 * visibility-paused countdown refresh only while kept items are actually present.
 */
export function useKeptRecordings() {
  const [kept, setKept] = useState<KeptRecording[]>([]);
  const mountedRef = useRef(true);
  const requestIdRef = useRef(0);

  const fetchKept = useCallback(async () => {
    const requestId = ++requestIdRef.current;
    try {
      const next = await invoke<KeptRecording[]>("list_kept_dictations");
      if (!mountedRef.current || requestId !== requestIdRef.current) return;
      setKept((prev) => (sameKeptList(prev, next) ? prev : next));
    } catch {
      if (!mountedRef.current || requestId !== requestIdRef.current) return;
      setKept((prev) => (prev.length === 0 ? prev : []));
    }
  }, []);

  useEffect(() => {
    mountedRef.current = true;
    let disposed = false;
    let unlisteners: Array<() => void> = [];

    void Promise.resolve().then(() => {
      if (!disposed) void fetchKept();
    });

    const events = [
      "kept-dictation-expired",
      "dictation-recovery",
      "transcription-added",
      "history-updated",
    ];
    void Promise.allSettled(
      events.map((eventName) =>
        listen(eventName, () => {
          if (!disposed) void fetchKept();
        }),
      ),
    ).then((results) => {
      const resolved = results.flatMap((result) =>
        result.status === "fulfilled" ? [result.value] : [],
      );
      if (disposed) {
        resolved.forEach((unsub) => unsub());
      } else {
        unlisteners = resolved;
      }
    });

    const handleVisibilityOrFocus = () => {
      if (!document.hidden) {
        void fetchKept();
      }
    };

    document.addEventListener("visibilitychange", handleVisibilityOrFocus);
    window.addEventListener("focus", handleVisibilityOrFocus);

    return () => {
      mountedRef.current = false;
      disposed = true;
      unlisteners.forEach((unsub) => unsub());
      unlisteners = [];
      document.removeEventListener("visibilitychange", handleVisibilityOrFocus);
      window.removeEventListener("focus", handleVisibilityOrFocus);
    };
  }, [fetchKept]);

  // Only tick countdowns while the window is visible and there is at least one kept clip.
  const hasKept = kept.length > 0;
  useEffect(() => {
    if (!hasKept) return;

    let timer: number | undefined;
    const stopTimer = () => {
      if (timer !== undefined) {
        window.clearInterval(timer);
        timer = undefined;
      }
    };
    const startTimer = () => {
      if (document.hidden || timer !== undefined) return;
      timer = window.setInterval(() => {
        if (document.hidden) {
          stopTimer();
          return;
        }
        void fetchKept();
      }, REFRESH_MS);
    };
    const handleVisibility = () => {
      if (document.hidden) {
        stopTimer();
      } else {
        startTimer();
      }
    };

    startTimer();
    document.addEventListener("visibilitychange", handleVisibility);

    return () => {
      stopTimer();
      document.removeEventListener("visibilitychange", handleVisibility);
    };
  }, [hasKept, fetchKept]);

  const refresh = useCallback(() => {
    void fetchKept();
  }, [fetchKept]);

  return { kept, refresh };
}
