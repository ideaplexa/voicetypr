import { invoke } from "@tauri-apps/api/core";
import { useSyncExternalStore } from "react";
import { toast } from "sonner";

/** How long a discarded recording can still be brought back. */
export const DISCARD_UNDO_MS = 8_000;

let discarded: ReadonlySet<string> = new Set();
const listeners = new Set<() => void>();

function setDiscarded(id: string, hidden: boolean) {
  const next = new Set(discarded);
  if (hidden) next.add(id);
  else next.delete(id);
  discarded = next;
  listeners.forEach((listener) => listener());
}

function subscribe(listener: () => void) {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

/** Recordings hidden from Home because the user discarded them. */
export function useDiscardedRecordings(): ReadonlySet<string> {
  return useSyncExternalStore(subscribe, () => discarded);
}

/**
 * Hides a kept recording at once and deletes its audio only when Undo runs out.
 * It lives outside Home so leaving the screen neither hurries nor drops the
 * deletion; quitting first keeps the audio.
 */
export function discardKeptRecording(id: string, onSettled: () => void) {
  if (discarded.has(id)) return;
  setDiscarded(id, true);
  const timer = window.setTimeout(() => {
    void invoke("discard_kept_dictation", { id })
      .catch(() => {
        setDiscarded(id, false);
        toast.error("Couldn't discard that recording.");
      })
      .finally(onSettled);
  }, DISCARD_UNDO_MS);
  toast("Audio deleted", {
    duration: DISCARD_UNDO_MS,
    action: {
      label: "Undo",
      onClick: () => {
        window.clearTimeout(timer);
        setDiscarded(id, false);
      },
    },
  });
}
