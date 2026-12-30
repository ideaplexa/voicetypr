import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { useCallback, useEffect, useRef } from "react";
import { useSetting } from "@/contexts/SettingsContext";
import { useRecording } from "@/hooks/useRecording";
import { hotkeyCaptureActive } from "@/lib/hotkey-capture";
import { createLogger } from "@/lib/logger";
import { isMacOS } from "@/lib/platform";
import { loadEffectivePrimaryShortcut } from "@/lib/primary-shortcut";
import { eventMatchesShortcut } from "@/lib/shortcut-event-match";

const log = createLogger("in-app-hotkey");

/**
 * Minimum gap between two in-app toggles. Guards against duplicate keydowns
 * (e.g. WebView2/IME quirks) and the rare case where the OS-level hook also
 * fires for the same press.
 */

/**
 * True when focus is inside an editable element (text input / textarea /
 * contenteditable). On macOS the fallback is limited to these.
 */
function isEditableTarget(target: EventTarget | null): boolean {
  if (!(target instanceof HTMLElement)) return false;
  if (target.isContentEditable) return true;
  const tag = target.tagName;
  return tag === "INPUT" || tag === "TEXTAREA";
}

function hasAltGraph(event: KeyboardEvent): boolean {
  return event.getModifierState?.("AltGraph") === true;
}

/**
 * In-app fallback for a combo recording hotkey (e.g. Ctrl+Space), matched on
 * keydown against the engine's resolved primary combo
 * (`get_effective_primary_shortcut`): anywhere in the window on Windows, in
 * editable fields on macOS, where a focused field or IME can swallow it. The
 * backend's shared press claim makes a press the native hook also heard toggle
 * once.
 *
 * Lone-modifier shortcuts (e.g. Control alone) are left to the native hook,
 * which hears our own windows on Windows too: emulating them here would toggle
 * a second time on key-up. Mount once in the main window.
 */
export function useInAppRecordingHotkey(): void {
  const hotkey = useSetting("hotkey");
  const recording = useRecording({ subscribe: false });

  // The combo the engine installs, once it has answered: a malformed stored
  // hotkey resolves to the fallback default. Undefined while a load is pending.
  const resolvedHotkeyRef = useRef<string | null | undefined>(undefined);
  const hybridRef = useRef(false);
  const primaryLoadTokenRef = useRef(0);

  const reloadPrimary = useCallback((): void => {
    const token = ++primaryLoadTokenRef.current;
    resolvedHotkeyRef.current = undefined;
    void loadEffectivePrimaryShortcut()
      .then((primary) => {
        if (token === primaryLoadTokenRef.current) {
          resolvedHotkeyRef.current = primary.hotkey;
          hybridRef.current = primary.mode === "hybrid";
        }
      })
      .catch(() => undefined);
  }, []);

  useEffect(() => {
    reloadPrimary();
    return () => { ++primaryLoadTokenRef.current; };
  }, [hotkey, reloadPrimary]);

  // Keep the latest hotkey + recording controls in a ref so the listeners are
  // bound once and never re-attach on state changes. Updated in an effect (not
  // during render) so reads always see the committed values.
  const latest = useRef({ hotkey, recording });
  useEffect(() => {
    latest.current = { hotkey, recording };
  });

  // Resolve directly from the backend, even before SettingsContext refreshes.
  useEffect(() => {
    let unlisten: (() => void) | undefined;
    let cancelled = false;
    void listen("shortcut-settings-changed", () => {
      reloadPrimary();
    }).then((unlistenFn) => {
      // listen() resolved after unmount → unlisten right away to avoid a leak;
      // otherwise hold the unlisten fn for cleanup.
      if (cancelled) {
        unlistenFn();
      } else {
        unlisten = unlistenFn;
      }
    });
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, [reloadPrimary]);

  useEffect(() => {
    // The backend routes the toggle like the native hotkey: it cancels a
    // pending start (still Idle here while the license loads) before reading
    // the state, so this must not pick start/stop from React state.
    // The backend owns the toggle window: it drops the hook's copy of this
    // press and honours a real second press as a stop when the window ends.
    const performToggle = (reason: string): void => {
      log.debug(`In-app ${reason} — toggling recording`);
      lastPress = Promise.resolve(latest.current.recording.toggleRecording()).catch(() => undefined);
    };

    // Windows and the macOS Hybrid fallback both need the matching release.
    // Track the key that completed it, and the press
    // in flight. Its release is reported after the press, for hold to talk.
    let combo: { code: string; ctrl: boolean; meta: boolean; shift: boolean; alt: boolean } | null = null;
    let lastPress: Promise<unknown> = Promise.resolve();
    const releaseCombo = (event: KeyboardEvent): void => {
      if (combo === null) return;
      const held =
        event.code !== combo.code &&
        (!combo.ctrl || event.ctrlKey) &&
        (!combo.meta || event.metaKey) &&
        (!combo.shift || event.shiftKey) &&
        (!combo.alt || event.altKey);
      if (held) return;
      combo = null;
      void lastPress.then(() => invoke("in_app_hotkey_released")).catch(() => undefined);
    };

    const onKeyDown = (event: KeyboardEvent) => {
      if (event.isComposing) return;
      // A capturing hotkey field owns every key, Escape included.
      if (hotkeyCaptureActive()) return;

      // Esc Esc cancel: report Esc here too. The backend counts a press both
      // routes saw once and decides whether this is the first or second press.
      // Esc is never consumed.
      if (!isMacOS && event.key === "Escape") {
        const state = latest.current.recording.state;
        if (!event.repeat && state !== "idle" && state !== "error") {
          void invoke("in_app_escape").catch(() => undefined);
        }
        return;
      }

      if (!isEditableTarget(event.target) && isMacOS) return;
      const resolvedHotkey = resolvedHotkeyRef.current;
      const currentHotkey = resolvedHotkey === undefined ? latest.current.hotkey : resolvedHotkey;
      if (!currentHotkey || event.repeat) return;
      // Only Ctrl/Cmd-class combos (the IME-swallowed class); leave bare keys
      // and Shift/Alt-only combos to the field's normal typing.
      if (!event.ctrlKey && !event.metaKey) return;
      // AltGr is reported as Ctrl+Alt on Windows and produces typed chars.
      if (hasAltGraph(event)) return;
      if (!eventMatchesShortcut(event, currentHotkey)) return;
      event.preventDefault();
      event.stopPropagation();
      performToggle("hotkey");
      if (!isMacOS || hybridRef.current) {
        combo = { code: event.code, ctrl: event.ctrlKey, meta: event.metaKey, shift: event.shiftKey, alt: event.altKey };
      }
    };

    // Capture phase: run before the focused field's own handlers.
    window.addEventListener("keydown", onKeyDown, true);
    window.addEventListener("keyup", releaseCombo, true);

    return () => {
      window.removeEventListener("keydown", onKeyDown, true);
      window.removeEventListener("keyup", releaseCombo, true);
    };
  }, []);
}
