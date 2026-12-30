import { isMacOS } from "@/lib/platform";
import { formatModifierLabel } from "@/lib/shortcut-display";
import type { ModifierSpec } from "@/types/shortcuts";
import type { BareModifierSpec, HotkeyCaptureMode } from "./types";

const GESTURES: Record<HotkeyCaptureMode, string> = {
  hold: "hold to record",
  toggle: "tap to start, tap to stop",
  hybrid: "tap or hold",
};

/** "Right ⌥ · tap or hold". Without a mode it names the key only. */
export function formatBareModifierDisplay(
  spec: BareModifierSpec,
  mode?: HotkeyCaptureMode,
): string {
  const label = formatModifierLabel(spec as ModifierSpec);
  return mode ? `${label} · ${GESTURES[mode]}` : label;
}

const SPOKEN_MAC: Record<string, string> = {
  CommandOrControl: "Command",
  Control: "Control",
  Alt: "Option",
  Shift: "Shift",
};
const SPOKEN_WINDOWS: Record<string, string> = {
  CommandOrControl: "Control",
  Control: "Control",
  Alt: "Alt",
  Shift: "Shift",
};

/** Key names a screen reader says, not the glyphs the keycaps show. */
export function spokenShortcut(shortcut: string): string {
  const names = isMacOS ? SPOKEN_MAC : SPOKEN_WINDOWS;
  return shortcut
    .split("+")
    .filter(Boolean)
    .map((key) => names[key] ?? key)
    .join(" ");
}

export function spokenModifier(spec: BareModifierSpec): string {
  const names: Record<string, string> = {
    alt: isMacOS ? "Option" : "Alt",
    meta: isMacOS ? "Command" : "Windows",
    control: "Control",
    shift: "Shift",
  };
  const side = spec.side === "either" ? "" : `${spec.side} `;
  return `${side}${names[spec.modifier] ?? spec.modifier}`;
}
