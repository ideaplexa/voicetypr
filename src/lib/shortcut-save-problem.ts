import { useSyncExternalStore } from "react";

/**
 * A shortcut save that was refused or could not be written. The store and the
 * installed shortcuts are unchanged; the reason is the backend's own words and
 * the one action repeats the save.
 */
export interface ShortcutSaveProblem {
  reason: string;
  retry: () => void;
  /** The action's label; "Try again" unless the fix is something else. */
  action?: string;
}

/** The backend's refusal of a shortcut list saved from a list that changed since (policy::SHORTCUTS_CHANGED). */
export const SHORTCUTS_CHANGED = "Your shortcuts changed since this list was loaded, so this change wasn't saved.";

/** Said when a failed save gives no reason of its own. */
export const SHORTCUT_NOT_SAVED = "Voicetypr couldn't save your shortcut, so nothing changed.";

/** The reason to show for a failed shortcut save. */
export function shortcutSaveReason(error: unknown): string {
  const reason = error instanceof Error ? error.message : typeof error === "string" ? error : "";
  return reason.trim() || SHORTCUT_NOT_SAVED;
}

let current: ShortcutSaveProblem | null = null;
const listeners = new Set<() => void>();

function publish(next: ShortcutSaveProblem | null) {
  current = next;
  for (const listener of listeners) listener();
}

/** The recording shortcut's last failed save, kept until the next attempt. */
export const shortcutSaveProblem = {
  report: (problem: ShortcutSaveProblem) => publish(problem),
  clear: () => publish(null),
  get: () => current,
  subscribe: (listener: () => void) => {
    listeners.add(listener);
    return () => listeners.delete(listener);
  },
};

/** The recording shortcut's last failed save, shared by every screen that saves it. */
export function useShortcutSaveProblem(): ShortcutSaveProblem | null {
  return useSyncExternalStore(shortcutSaveProblem.subscribe, shortcutSaveProblem.get);
}
