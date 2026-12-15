import { createLogger } from "@/lib/logger";
import { ValidationPresets } from "@/lib/keyboard-normalizer";
import { isMacOS } from "@/lib/platform";
import { shortcutKeyCaps } from "@/lib/shortcut-key-caps";
import type {
  ModifierKind,
  ModifierSide,
  RecordingShortcut,
  RecordingShortcutVerdict,
} from "@/types/shortcuts";
import { invoke } from "@tauri-apps/api/core";
import { useEffect, useState } from "react";

const log = createLogger("recording-shortcut-verdict");

/**
 * Capture records any key or combo; whether it can be saved is the backend's
 * verdict, never a rule on the screen.
 */
export const RECORDING_CAPTURE_RULES = ValidationPresets.custom({});

/** "Ctrl + Space" for "Control+Space": the label of a suggested shortcut's action. */
export function formatSuggestedShortcut(shortcut: string): string {
  return shortcutKeyCaps(shortcut, isMacOS ? "darwin" : "windows").join(" + ");
}

export function loneModifierShortcut(
  spec: { modifier: string; side: string },
  hold: boolean,
): RecordingShortcut {
  return {
    kind: "lone_modifier",
    modifier: spec.modifier as ModifierKind,
    side: spec.side as ModifierSide,
    gesture: hold ? "hold" : "tap",
  };
}

/**
 * Asks `check_recording_shortcut` about a captured shortcut. Null while there is
 * nothing to check or the answer is on its way; a failed check is a refusal, so
 * nothing unchecked looks saveable.
 */
export function useRecordingShortcutVerdict(
  shortcut: RecordingShortcut | null,
): RecordingShortcutVerdict | null {
  const key = shortcut ? JSON.stringify(shortcut) : null;
  const [answer, setAnswer] = useState<{ key: string; verdict: RecordingShortcutVerdict } | null>(
    null,
  );
  useEffect(() => {
    if (!key) return;
    let cancelled = false;
    invoke<RecordingShortcutVerdict>("check_recording_shortcut", {
      shortcut: JSON.parse(key) as RecordingShortcut,
    })
      .then((verdict) => {
        if (!cancelled) setAnswer({ key, verdict });
      })
      .catch(() => {
        log.error("Recording shortcut check failed");
        if (!cancelled) {
          setAnswer({
            key,
            verdict: {
              ok: false,
              reason: "invalid",
              message: "Voicetypr couldn’t check this shortcut. Try it again or pick another.",
              suggested: null,
            },
          });
        }
      });
    return () => {
      cancelled = true;
    };
  }, [key]);
  return answer && answer.key === key ? answer.verdict : null;
}
