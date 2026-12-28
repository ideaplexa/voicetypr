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
      using: { hotkey: string | null; binding: ShortcutBinding | null; mode: "hold" | "toggle" | "hybrid" } | null;
      /** Rows that can't record, which choosing a shortcut turns off. */
      lost_rows: number;
      /** Rows this version can't read, which choosing a shortcut removes. */
      unreadable_rows: number;
    };

/** The notice's reason in the user's words. Its one fix is choosing a new shortcut on the Recording page. */
export interface ShortcutNotice {
  reason: string;
}

function usingNow(using: Extract<ShortcutStatus, { state: "unusable" }>["using"]): string | null {
  const modifier = using?.binding?.modifier;
  if (using?.binding && modifier) {
    const gesture = using.mode === "hybrid" ? "Tap or hold" : using.binding.trigger_kind === "modifier_hold" ? "Hold" : "Tap";
    return `${gesture} ${formatModifierLabel(modifier)} to record for now.`;
  }
  if (!using?.hotkey) return null;
  const keys = formatSuggestedShortcut(using.hotkey);
  if (using.mode === "hybrid") return `Tap or hold ${keys} to record for now.`;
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
  const unreadable = status.unreadable_rows;
  const reason =
    status.key === "unreadable"
      ? `${unreadable > 1 ? `${unreadable} of your saved shortcuts` : "One of your saved shortcuts"} can't be read by this version.`
      : status.shortcut
        ? `Your ${which} ${formatSuggestedShortcut(status.shortcut)} ${problem}.`
        : `One of your saved shortcuts ${problem}.`;
  const rows = (count: number, what: string) => `${count === 1 ? "1 saved shortcut" : `${count} saved shortcuts`} ${what}`;
  const effects = [
    status.lost_rows > 0 &&
      (status.key === "shortcut" && status.lost_rows === 1 ? "turns it off" : `turns off ${rows(status.lost_rows, "that can't record")}`),
    unreadable > 0 &&
      (status.key === "unreadable" ? `removes ${unreadable > 1 ? "them" : "it"}` : `removes ${rows(unreadable, "this version can't read")}`),
  ].filter(Boolean);
  const choosing = effects.length ? ` Choosing a shortcut ${effects.join(" and ")}.` : "";
  const using = usingNow(status.using);
  return { reason: `${reason}${using ? ` ${using}` : ""}${choosing}` };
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
