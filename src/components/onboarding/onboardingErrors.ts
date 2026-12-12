// Backend errors come back from invoke() as plain strings that may carry key
// names or file details, so only a coarse kind is logged and shown.
/** The backend rule refused the shortcut; its message is the user's reason. */
export class ShortcutRefused extends Error {}

export function describeSaveError(error: unknown): { kind: string; message: string } {
  if (error instanceof ShortcutRefused) return { kind: "refused", message: error.message };
  const raw = error instanceof Error ? error.message : typeof error === "string" ? error : "";
  if (
    /^Invalid (key combination|shortcut format|hotkey)|modifier-only|Escape is reserved/.test(raw)
  ) {
    return { kind: "invalid_key", message: "Voicetypr can’t use that key as a shortcut." };
  }
  if (/duplicates|are the same|Duplicate enabled/.test(raw)) {
    return {
      kind: "conflict",
      message: "That shortcut is already used by another Voicetypr shortcut.",
    };
  }
  if (/settings store|save settings/i.test(raw)) {
    return { kind: "settings_save", message: "Voicetypr couldn’t save your settings." };
  }
  return { kind: "unknown", message: "Voicetypr couldn’t save your shortcut." };
}
