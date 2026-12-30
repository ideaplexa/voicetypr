import { isMacOS } from "@/lib/platform";
import type { ModifierSpec, ShortcutBinding } from "@/types/shortcuts";
import { formatKeyForDisplay } from "@/lib/keyboard-normalizer";
export { findActivePrimaryBinding } from "@/lib/primary-shortcut";

const WINDOWS_MOD_NAMES: Record<string, string> = { meta: "Win" };

const BARE_MOD_ICONS: Record<string, string> = {
  alt: "⌥",
  meta: "⌘",
  control: "⌃",
  shift: "⇧",
};

/**
 * Locate the active native "primary" recording trigger among shortcut bindings.
 *
 * The primary is the onboarding hold binding, or — failing that — the first
 * enabled engine-kind binding (`modifier_hold` / `isolated_tap`)
 * that drives recording (`hold_to_record` / `toggle_recording`). Combo shortcuts
 * live in `settings.hotkey` (the `global_shortcut` path) and are intentionally
 * not considered here.
 *
 * Returns `null` when the active primary is a combo, or nothing is set.
 */
/** Format a side-specific bare modifier as a compact label, e.g. "Right ⌥". */
export function formatModifierLabel(mod: ModifierSpec): string {
  const sideLabel = mod.side === "right" ? "Right " : mod.side === "left" ? "Left " : "";
  const modLabel = isMacOS
    ? (BARE_MOD_ICONS[mod.modifier] ?? mod.modifier)
    : (WINDOWS_MOD_NAMES[mod.modifier] ??
      mod.modifier.charAt(0).toUpperCase() + mod.modifier.slice(1));
  return `${sideLabel}${modLabel}`;
}

/**
 * Resolve the ACTIVE primary recording trigger to a single display string.
 *
 * This is the single source of truth for "what trigger starts recording":
 * - Bare-modifier primary (stored in `ShortcutSettings`; `hotkey` is empty) → a
 *   human label such as "Hold ⌘ to talk" or "Tap ⌥ to toggle".
 * - Combo primary (stored in `settings.hotkey`) → the combo formatted for humans
 *   (e.g. `⌘+⇧+␣` on macOS, `Ctrl+Shift+Space` elsewhere).
 * - Nothing configured → "Not set".
 *
 * Never falls back to a hardcoded default like `Cmd+Shift+Space`.
 */
export function formatPrimaryHotkeyLabel(
  binding: ShortcutBinding | null,
  hotkey: string | undefined,
  mode?: import("@/lib/primary-shortcut").EffectivePrimaryShortcut["mode"],
): string {
  const modSpec = binding?.modifier;
  if (modSpec) {
    const mod = formatModifierLabel(modSpec);
    if (mode === "hybrid") return `Tap or hold ${mod}`;
    if (binding?.trigger_kind === "modifier_hold") return `Hold ${mod} to talk`;
    if (binding?.trigger_kind === "isolated_tap") return `Tap ${mod} to toggle`;
    return mod;
  }
  if (hotkey) {
    // Format the combo for humans (CommandOrControl -> ⌘/Ctrl, Shift -> ⇧, ...)
    // instead of leaking the raw accelerator string into the UI.
    return hotkey
      .split("+")
      .filter(Boolean)
      .map((key) => formatKeyForDisplay(key, isMacOS))
      .join("+");
  }
  return "Not set";
}

/** The gesture that goes before the primary shortcut's keys. */
export function shortcutVerb(mode: import("@/lib/primary-shortcut").PrimaryMode): "Hold" | "Press" | "Tap or hold" {
  if (mode === "hybrid") return "Tap or hold";
  return mode === "push_to_talk" ? "Hold" : "Press";
}
