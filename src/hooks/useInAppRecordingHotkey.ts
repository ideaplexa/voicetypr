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
import type { ModifierSpec, ShortcutBinding } from "@/types/shortcuts";

const log = createLogger("in-app-hotkey");

/**
 * Minimum gap between two in-app toggles. Guards against duplicate keydowns
 * (e.g. WebView2/IME quirks) and the rare case where the OS-level hook also
 * fires for the same press.
 */
const TOGGLE_DEBOUNCE_MS = 300;

/** DOM `KeyboardEvent.code` prefix for each bare-modifier kind. */
const MODIFIER_CODE_PREFIX: Record<ModifierSpec["modifier"], string> = {
  control: "Control",
  alt: "Alt",
  meta: "Meta",
  shift: "Shift",
};

/**
 * True when focus is inside an editable element (text input / textarea /
 * contenteditable). Bare-modifier emulation, and every path on macOS, is
 * limited to these: a tap fires on key-up while the native hook fires on
 * key-down, so emulating it where the hook works would double-trigger.
 */
function isEditableTarget(target: EventTarget | null): boolean {
  if (!(target instanceof HTMLElement)) return false;
  if (target.isContentEditable) return true;
  const tag = target.tagName;
  return tag === "INPUT" || tag === "TEXTAREA";
}

/** True when the event's physical key is the configured bare modifier + side. */
function eventMatchesBareModifier(event: KeyboardEvent, spec: ModifierSpec): boolean {
  const code = event.code || "";
  if (!code.startsWith(MODIFIER_CODE_PREFIX[spec.modifier])) return false;
  if (spec.side === "left") return code.endsWith("Left");
  if (spec.side === "right") return code.endsWith("Right");
  return true; // "either"
}

/** True when a modifier OTHER than the configured one is currently held. */
function hasOtherModifierHeld(event: KeyboardEvent, spec: ModifierSpec): boolean {
  return (
    (spec.modifier !== "control" && event.ctrlKey) ||
    (spec.modifier !== "alt" && event.altKey) ||
    (spec.modifier !== "shift" && event.shiftKey) ||
    (spec.modifier !== "meta" && event.metaKey)
  );
}

function hasAltGraph(event: KeyboardEvent): boolean {
  return event.getModifierState?.("AltGraph") === true;
}

function isAltGraphSecondKey(event: KeyboardEvent): boolean {
  return hasAltGraph(event) || event.code === "AltRight" || event.key === "AltGraph";
}

type BareModifierFallback = {
  modifier: ModifierSpec;
  kind: "isolated_tap" | "modifier_hold";
};

/**
 * Resolve a bare-modifier primary we can emulate with DOM key events:
 * isolated-tap toggles on clean keydown->keyup, while modifier-hold mirrors the
 * native hold_to_record path by starting on keydown and stopping on keyup.
 */
function bareModifierFallback(binding: ShortcutBinding | null): BareModifierFallback | null {
  if (!binding?.modifier) return null;
  if (!binding.enabled) return null;
  if (binding.action === "toggle_recording" && binding.trigger_kind === "isolated_tap") {
    return { modifier: binding.modifier, kind: "isolated_tap" };
  }
  if (binding.action === "hold_to_record" && binding.trigger_kind === "modifier_hold") {
    return { modifier: binding.modifier, kind: "modifier_hold" };
  }
  return null;
}

/**
 * In-app fallback for the recording hotkey.
 *
 * The OS-level `keytrigger` engine starts/stops recording globally, but on
 * Windows its low-level hook receives nothing while one of our own WebView2
 * windows has focus, so the global hotkey silently does nothing. Because the
 * keys still reach the DOM, this hook re-handles them:
 *   - combos (e.g. Ctrl+Space) — matched on keydown against the engine's
 *     resolved primary combo (`get_effective_primary_shortcut`),
 *     anywhere in the window on Windows, in editable fields on macOS;
 *   - bare-modifier isolated-tap (e.g. Control alone) — a clean modifier
 *     keydown→keyup with no other key, matched against the native primary
 *     binding (which leaves `settings.hotkey` empty).
 *
 * Editable-focus gating is mandatory: a tap fires on key-UP while the native
 * hook starts on key-DOWN, so emulating it where the native hook works would
 * start-then-stop. Mount once in the main window (it has the text inputs).
 */
export function useInAppRecordingHotkey(): void {
  const hotkey = useSetting("hotkey");
  const recording = useRecording();
  const lastToggleRef = useRef(0);

  // The combo the engine installs, once it has answered: a malformed stored
  // hotkey resolves to the fallback default. Undefined while a load is pending.
  const resolvedHotkeyRef = useRef<string | null | undefined>(undefined);
  // Only emulate the backend's effective bare primary on Windows.
  const bareModifierRef = useRef<BareModifierFallback | null>(null);
  const primaryLoadTokenRef = useRef(0);

  const reloadPrimary = useCallback((): void => {
    const token = ++primaryLoadTokenRef.current;
    resolvedHotkeyRef.current = undefined;
    bareModifierRef.current = null;
    void loadEffectivePrimaryShortcut()
      .then((primary) => {
        if (token !== primaryLoadTokenRef.current) return;
        resolvedHotkeyRef.current = primary.hotkey;
        bareModifierRef.current = isMacOS || primary.hotkey ? null : bareModifierFallback(primary.binding);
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
    // A pending lone-modifier tap: the code of the modifier pressed with no
    // other key + the recording state at keydown. Cleared on completion, on any
    // intervening key, or on focus/visibility loss.
    let pendingTap: { code: string; stateAtDown: string } | null = null;
    let activeHoldCode: string | null = null;
    let pendingHoldStart: number | null = null;
    let holdStartDispatched = false;
    let holdStartPromise: Promise<boolean> | null = null;

    // The backend routes the toggle like the native hotkey: it cancels a
    // pending start (still Idle here while the license loads) before reading
    // the state, so this must not pick start/stop from React state.
    const performToggle = (reason: string): boolean => {
      const now = Date.now();
      if (now - lastToggleRef.current < TOGGLE_DEBOUNCE_MS) return false;
      lastToggleRef.current = now;
      log.debug(`In-app ${reason} in editable field — toggling recording`);
      lastPress = Promise.resolve(latest.current.recording.toggleRecording()).catch(() => undefined);
      return true;
    };

    // A combo press sent on Windows: the key that completed it, and the press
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

    const startHold = (): boolean => {
      const { recording: currentRecording } = latest.current;
      const state = currentRecording.state;
      if (state === "idle" || state === "error") {
        log.debug("In-app bare-modifier hold in editable field — starting recording");
        // Keep the start promise so a stop that races this in-flight start can
        // chain after it — a stop_recording that reaches the backend before the
        // start publishes `Starting` is silently dropped, and the start also
        // clears pending_stop_after_start before Starting (stale-flag hygiene),
        // so backend-side queueing cannot cover this window.
        holdStartPromise = currentRecording.startRecording();
        return true;
      }
      return false;
    };

    const clearPendingHoldStart = (): void => {
      if (pendingHoldStart !== null) {
        window.clearTimeout(pendingHoldStart);
        pendingHoldStart = null;
      }
    };

    const armHoldStart = (code: string): void => {
      clearPendingHoldStart();
      pendingHoldStart = window.setTimeout(() => {
        pendingHoldStart = null;
        if (activeHoldCode === code) {
          holdStartDispatched = startHold();
        }
      }, 0);
    };

    const cancelHoldBeforeStart = (): void => {
      clearPendingHoldStart();
      // The hold-start timer can fire between AltGr's synthesized Control
      // keydown and the AltGraph keydown that reveals it was never a bare
      // hold — if the start already dispatched, stop it or the recording
      // sticks with no keyup owner.
      if (holdStartDispatched) {
        stopHold();
      }
      activeHoldCode = null;
      holdStartDispatched = false;
    };

    const stopHold = (): void => {
      const { recording: currentRecording } = latest.current;
      const state = currentRecording.state;
      const startInFlight = holdStartPromise;
      holdStartPromise = null;
      if (startInFlight) {
        log.debug("In-app bare-modifier hold — stop chained after in-flight start");
        void startInFlight.then(
          (started) => {
            // startRecording reports its own outcome — React state can be
            // stale at settle time (events/re-renders lag the invoke), so it
            // must not gate this. Stop only a start that actually took; a
            // failed start keeps its error state instead of being reset.
            if (started) {
              void latest.current.recording.stopRecording();
            }
          },
          () => {},
        );
        return;
      }
      if (state === "recording" || state === "starting" || activeHoldCode) {
        log.debug("In-app bare-modifier hold in editable field — stopping recording");
        void currentRecording.stopRecording();
      }
    };

    const onKeyDown = (event: KeyboardEvent) => {
      // Every intervening key cancels a tap, including composition and events
      // outside the field. Only the armed modifier's auto-repeat is harmless.
      if (pendingTap && !(event.repeat && event.code === pendingTap.code)) {
        pendingTap = null;
      }
      if (event.isComposing) return;
      // A capturing hotkey field owns every key, Escape included.
      if (hotkeyCaptureActive()) return;

      // Esc Esc cancel: the Windows hook is blind in our window, so report Esc
      // here. The backend counts a press both routes saw once and decides
      // whether this is the first or second press. Esc is never consumed.
      if (!isMacOS && event.key === "Escape") {
        const state = latest.current.recording.state;
        if (!event.repeat && state !== "idle" && state !== "error") {
          void invoke("in_app_escape").catch(() => undefined);
        }
        return;
      }

      const editable = isEditableTarget(event.target);

      const resolvedHotkey = resolvedHotkeyRef.current;
      const currentHotkey = resolvedHotkey === undefined ? latest.current.hotkey : resolvedHotkey;
      const bareModifier = bareModifierRef.current;

      if (bareModifier) {
        if (!editable) return;
        if (eventMatchesBareModifier(event, bareModifier.modifier)) {
          if (event.repeat) return; // held modifier auto-repeats; keep the pending tap/hold
          if (hasOtherModifierHeld(event, bareModifier.modifier) || hasAltGraph(event)) {
            pendingTap = null;
            cancelHoldBeforeStart();
            return;
          }
          if (bareModifier.kind === "modifier_hold") {
            if (activeHoldCode !== null || holdStartPromise !== null) {
              // A hold is already live (duplicate keydown without repeat —
              // lost keyup, focus churn). Rebind to the latest physical key so
              // its keyup owns the stop, but preserve the dispatched state and
              // in-flight start: re-arming here would clobber
              // holdStartDispatched and orphan the recording.
              activeHoldCode = event.code;
              return;
            }
            activeHoldCode = event.code;
            holdStartDispatched = false;
            armHoldStart(event.code);
            return;
          }
          pendingTap = { code: event.code, stateAtDown: latest.current.recording.state };
          return;
        }
        if (activeHoldCode && isAltGraphSecondKey(event)) {
          cancelHoldBeforeStart();
        }
        return;
      }

      // ── Combo path (e.g. Ctrl+Space) ─────────────────────────────────────
      // On Windows the low-level hook is not called at all while one of our
      // WebView2 windows has focus (wry#1761), so the DOM is the only route
      // there: handle the combo anywhere in the window. The backend collapses
      // a press that both routes saw into one toggle.
      if (!editable && isMacOS) return;
      if (currentHotkey) {
        if (event.repeat) return;
        // Only Ctrl/Cmd-class combos (the IME-swallowed class); leave bare keys
        // and Shift/Alt-only combos to the field's normal typing.
        if (!event.ctrlKey && !event.metaKey) return;
        // AltGr is reported as Ctrl+Alt on Windows and produces typed chars.
        if (hasAltGraph(event)) return;
        if (!eventMatchesShortcut(event, currentHotkey)) return;
        event.preventDefault();
        if (performToggle("hotkey") && !isMacOS) {
          combo = { code: event.code, ctrl: event.ctrlKey, meta: event.metaKey, shift: event.shiftKey, alt: event.altKey };
        }
        return;
      }
    };

    const onKeyUp = (event: KeyboardEvent) => {
      releaseCombo(event);
      if (activeHoldCode && event.code === activeHoldCode) {
        clearPendingHoldStart();
        if (event.isComposing) {
          activeHoldCode = null;
          holdStartDispatched = false;
          return;
        }
        if (!isEditableTarget(event.target)) {
          activeHoldCode = null;
          holdStartDispatched = false;
          return;
        }
        if (holdStartDispatched || holdStartPromise !== null) {
          stopHold();
        }
        activeHoldCode = null;
        holdStartDispatched = false;
        return;
      }
      const pending = pendingTap;
      if (!pending || event.code !== pending.code) return;
      pendingTap = null;
      if (event.isComposing || hasAltGraph(event)) return;
      if (!isEditableTarget(event.target)) return;
      // Bail if the recording state moved since keydown (e.g. the native hook
      // did fire) — avoids a start→stop stutter.
      if (latest.current.recording.state !== pending.stateAtDown) return;
      performToggle("bare-modifier tap");
    };

    const clearPending = () => {
      clearPendingHoldStart();
      if (activeHoldCode) {
        if (holdStartDispatched) {
          stopHold();
        }
        activeHoldCode = null;
        holdStartDispatched = false;
      }
      pendingTap = null;
    };

    // Capture phase: run before the focused field's own handlers.
    window.addEventListener("keydown", onKeyDown, true);
    window.addEventListener("keyup", onKeyUp, true);
    window.addEventListener("blur", clearPending, true);
    document.addEventListener("visibilitychange", clearPending);

    return () => {
      clearPending();
      window.removeEventListener("keydown", onKeyDown, true);
      window.removeEventListener("keyup", onKeyUp, true);
      window.removeEventListener("blur", clearPending, true);
      document.removeEventListener("visibilitychange", clearPending);
    };
  }, []);
}
