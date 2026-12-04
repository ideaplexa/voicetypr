import type { ShortcutBinding } from "@/types/shortcuts";
import { invoke } from "@tauri-apps/api/core";

export type PrimaryMode = "toggle" | "push_to_talk";

export interface PrimaryShortcut {
  binding: ShortcutBinding | null;
  hotkey: string | undefined;
  mode: PrimaryMode;
}

export interface EffectivePrimaryShortcut {
  binding: ShortcutBinding | null;
  hotkey: string | null;
  mode: "hold" | "toggle";
}

/** Read the engine's resolved primary, including its synthesized fallback. */
export function loadEffectivePrimaryShortcut(): Promise<EffectivePrimaryShortcut> {
  return invoke<EffectivePrimaryShortcut>("get_effective_primary_shortcut");
}

const ONBOARDING_PRIMARY_ID = "onboarding-primary-hold";

/**
 * Ids the primary-shortcut writer mints for its lone-modifier row:
 * `onboarding-primary-hold`, or `onboarding-primary-hold-N` when that id was taken.
 * Mirrors `is_onboarding_primary_id` in src-tauri/src/trigger/mapping.rs.
 */
export function isOnboardingPrimaryId(id: string): boolean {
  const trimmed = id.trim();
  if (trimmed === ONBOARDING_PRIMARY_ID) return true;
  const n = trimmed.startsWith(`${ONBOARDING_PRIMARY_ID}-`) ? trimmed.slice(ONBOARDING_PRIMARY_ID.length + 1) : "";
  return /^\+?\d+$/.test(n) && Number(n) <= 0xffffffff;
}

/** The lone-modifier recording row the primary-shortcut writer owns, as `replace_primary` in commands/shortcuts.rs finds it. */
export function isOnboardingPrimaryRow(binding: ShortcutBinding): boolean {
  return isOnboardingPrimaryId(binding.id) &&
    (binding.action === "hold_to_record" || binding.action === "toggle_recording") &&
    (binding.trigger_kind === "modifier_hold" || binding.trigger_kind === "isolated_tap");
}

/** The id `replace_primary` gives a new primary row: the base id, or the first free `-N` beside a row that holds it. */
export function freeOnboardingPrimaryId(bindings: ShortcutBinding[]): string {
  const taken = new Set(bindings.map((binding) => binding.id.trim()));
  let id = ONBOARDING_PRIMARY_ID;
  for (let suffix = 2; taken.has(id); suffix++) id = `${ONBOARDING_PRIMARY_ID}-${suffix}`;
  return id;
}

/** Resolve the recording trigger and behavior that the user actually has active. */
export function findActivePrimaryBinding(bindings: ShortcutBinding[]): ShortcutBinding | null {
  const eligible = bindings.filter((binding) =>
    binding.enabled &&
    (binding.action === "hold_to_record" || binding.action === "toggle_recording") &&
    (binding.trigger_kind === "modifier_hold" || binding.trigger_kind === "isolated_tap"),
  );
  return eligible.find((binding) => isOnboardingPrimaryId(binding.id)) ?? eligible[0] ?? null;
}

export function resolvePrimaryShortcut(
  settings: { hotkey?: string; recording_mode?: PrimaryMode } | null | undefined,
  bindings: ShortcutBinding[],
): PrimaryShortcut {
  const hotkey = settings?.hotkey || undefined;
  const binding = hotkey ? null : findActivePrimaryBinding(bindings);
  return {
    binding,
    hotkey,
    mode: binding?.action === "hold_to_record" ? "push_to_talk" : binding ? "toggle" : settings?.recording_mode ?? "toggle",
  };
}
