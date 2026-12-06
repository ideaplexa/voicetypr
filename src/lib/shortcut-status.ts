import { createLogger } from "@/lib/logger";
import { formatModifierLabel } from "@/lib/shortcut-display";
import { formatSuggestedShortcut } from "@/hooks/useRecordingShortcutVerdict";
import type { ShortcutBinding } from "@/types/shortcuts";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { useEffect, useState } from "react";

const log = createLogger("ShortcutStatus");

/** A stored recording shortcut that can't record, as `get_shortcut_status` reports it. */
export type ShortcutStatus =
  | { state: "usable" }
  | {
      state: "unusable";
      key: "primary" | "push_to_talk" | "shortcut" | "unreadable";
      reason: "malformed" | "unsupported_key" | "reserved_escape" | "never_fires";
      shortcut: string | null;
      using: { hotkey: string | null; binding: ShortcutBinding | null; mode: "hold" | "toggle" } | null;
    };

/** The notice: its reason in the user's words, and where choosing a shortcut fixes it. */
export interface ShortcutNotice {
  reason: string;
  /** The Recording page's shortcut editor, or the Shortcuts settings list. */
  fix: "primary" | "list";
}

function usingNow(using: Extract<ShortcutStatus, { state: "unusable" }>["using"]): string | null {
  const modifier = using?.binding?.modifier;
  if (using?.binding && modifier) {
    const gesture = using.binding.trigger_kind === "modifier_hold" ? "Hold" : "Tap";
    return `${gesture} ${formatModifierLabel(modifier)} to record for now.`;
  }
  if (!using?.hotkey) return null;
  const keys = formatSuggestedShortcut(using.hotkey);
  return using.mode === "hold" ? `Hold ${keys} to record for now.` : `Using ${keys} for now.`;
}

/** The notice for a stored shortcut that can't record, or null when every stored shortcut records. */
export function shortcutNotice(status: ShortcutStatus | null): ShortcutNotice | null {
  if (!status || status.state === "usable") return null;
  const which = status.key === "push_to_talk" ? "push-to-talk shortcut" : "shortcut";
  const problem =
    status.reason === "never_fires"
      ? "never reaches Voicetypr on this computer"
      : status.reason === "reserved_escape"
        ? "is kept for cancelling a recording"
        : "isn't supported in this version";
  const reason =
    status.key === "unreadable"
      ? "One of your saved shortcuts can't be read by this version. Saving your shortcuts removes it."
      : status.shortcut
        ? `Your ${which} ${formatSuggestedShortcut(status.shortcut)} ${problem}.`
        : `One of your saved shortcuts ${problem}.`;
  const using = usingNow(status.using);
  return {
    reason: using ? `${reason} ${using}` : reason,
    fix: status.key === "primary" || status.key === "push_to_talk" ? "primary" : "list",
  };
}

/** The stored-shortcut status, kept current by `shortcut-status-changed`. */
export function useShortcutStatus(): ShortcutStatus | null {
  const [status, setStatus] = useState<ShortcutStatus | null>(null);
  useEffect(() => {
    let active = true;
    let stop: (() => void) | null = null;
    // Listen first, so a change published while the snapshot is read is not lost.
    listen<ShortcutStatus>("shortcut-status-changed", (event) => {
      if (active) setStatus(event.payload);
    })
      .then((unlisten) => {
        if (!active) return unlisten();
        stop = unlisten;
        return invoke<ShortcutStatus>("get_shortcut_status").then((value) => {
          if (active) setStatus((current) => current ?? value);
        });
      })
      .catch((error) => log.error("Failed to read shortcut status:", error));
    return () => {
      active = false;
      stop?.();
    };
  }, []);
  return status;
}
