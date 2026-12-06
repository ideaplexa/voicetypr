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

/** The notice's reason in the user's words, or null when every stored shortcut records. */
export function describeShortcutStatus(status: ShortcutStatus | null): string | null {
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
      ? "One of your saved shortcuts can't be read by this version."
      : status.shortcut
        ? `Your ${which} ${formatSuggestedShortcut(status.shortcut)} ${problem}.`
        : `One of your saved shortcuts ${problem}.`;
  const using = status.using?.binding?.modifier
    ? formatModifierLabel(status.using.binding.modifier)
    : status.using?.hotkey
      ? formatSuggestedShortcut(status.using.hotkey)
      : null;
  return using ? `${reason} Using ${using} for now.` : reason;
}

/** The stored-shortcut status, kept current by `shortcut-status-changed`. */
export function useShortcutStatus(): ShortcutStatus | null {
  const [status, setStatus] = useState<ShortcutStatus | null>(null);
  useEffect(() => {
    let active = true;
    const unlisten = listen<ShortcutStatus>("shortcut-status-changed", (event) => {
      if (active) setStatus(event.payload);
    });
    invoke<ShortcutStatus>("get_shortcut_status")
      .then((value) => {
        if (active) setStatus((current) => current ?? value);
      })
      .catch((error) => log.error("Failed to read shortcut status:", error));
    return () => {
      active = false;
      void unlisten.then((stop) => stop());
    };
  }, []);
  return status;
}
