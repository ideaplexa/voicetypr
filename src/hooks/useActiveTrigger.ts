import { useCallback, useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { loadEffectivePrimaryShortcut, type EffectivePrimaryShortcut } from "@/lib/primary-shortcut";
import {
  formatModifierLabel,
  formatPrimaryHotkeyLabel,
} from "@/lib/shortcut-display";
import type { PrimaryMode } from "@/lib/primary-shortcut";

export interface ActiveTrigger {
  mode: PrimaryMode;
  /** Full descriptive label for the active primary trigger (source of truth). */
  label: string;
  /** Raw combo hotkey string, if the active primary is a combo (`settings.hotkey`). */
  hotkey: string | undefined;
  /**
   * Combo string or bare-modifier key token, suitable for kbd styling
   * (`formatHotkey`). For combos this is the `+`-delimited string; for a
   * bare-modifier primary it is the modifier token (e.g. "⌘"); otherwise the
   * descriptive `label`.
   */
  kbdLabel: string;
}

/**
 * Resolve the ACTIVE primary recording trigger reactively.
 *
 * A bare-modifier primary intentionally has an empty `settings.hotkey` (the real
 * trigger lives in `ShortcutSettings`), so callers MUST NOT fall back to a
 * default like `Cmd+Shift+Space` when `hotkey` is empty. This hook loads the
 * native primary binding in that case and resolves the label via the shared
 * `formatPrimaryHotkeyLabel`, keeping every display site consistent.
 */
export function useActiveTrigger(
  settings: { hotkey?: string; recording_mode?: PrimaryMode } | null | undefined,
): ActiveTrigger {
  const [effective, setEffective] = useState<EffectivePrimaryShortcut | null>(null);
  const mountedRef = useRef(true);
  const loadTokenRef = useRef(0);

  const refresh = useCallback(() => {
    const token = ++loadTokenRef.current;
    void loadEffectivePrimaryShortcut()
      .then((result) => {
        if (mountedRef.current && token === loadTokenRef.current) {
          setEffective(result);
        }
      })
      .catch(() => undefined);
  }, []);

  // Subscribe once on mount so settings hydration never tears down and re-registers the listener.
  useEffect(() => {
    mountedRef.current = true;
    let cancelled = false;
    let unlisten: (() => void) | undefined;

    void listen("shortcut-settings-changed", refresh)
      .then((dispose) => {
        if (cancelled) dispose();
        else unlisten = dispose;
      })
      .catch(() => undefined);

    return () => {
      mountedRef.current = false;
      cancelled = true;
      unlisten?.();
    };
  }, [refresh]);

  // Skip the boot query until settings have hydrated, then refresh when shortcut settings change.
  const hasSettings = settings != null;
  useEffect(() => {
    if (!hasSettings) return;
    refresh();
  }, [hasSettings, settings?.hotkey, settings?.recording_mode, refresh]);

  const binding = effective?.binding ?? null;
  const hotkey = effective?.hotkey ?? (effective ? undefined : settings?.hotkey || undefined);
  const label = !effective && !settings?.hotkey ? "Loading shortcut…" : formatPrimaryHotkeyLabel(binding, hotkey, effective?.mode);
  return {
    mode: effective ? (effective.mode === "hold" ? "push_to_talk" : effective.mode) : settings?.recording_mode ?? "toggle",
    label,
    hotkey,
    kbdLabel: hotkey || (binding?.modifier ? formatModifierLabel(binding.modifier) : label),
  };
}
