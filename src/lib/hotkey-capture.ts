import { invoke } from "@tauri-apps/api/core";

/**
 * While a hotkey field captures keys, its presses belong to the field: the
 * recording shortcut and Escape fire nothing, in the native hook and the
 * in-window fallback alike. The backend flag is cleared whenever the window
 * loses focus, and re-sent here when it comes back with a field still open.
 */
let holders = 0;

function publish(active: boolean): void {
  void invoke("set_hotkey_capture", { active }).catch(() => undefined);
}

const onBlur = () => publish(false);
const onFocus = () => publish(true);

export function hotkeyCaptureActive(): boolean {
  return holders > 0;
}

/** Marks a field as capturing until the returned release is called. */
export function holdHotkeyCapture(): () => void {
  holders++;
  if (holders === 1) {
    window.addEventListener("blur", onBlur);
    window.addEventListener("focus", onFocus);
    if (document.hasFocus()) publish(true);
  }
  let held = true;
  return () => {
    if (!held) return;
    held = false;
    holders--;
    if (holders === 0) {
      window.removeEventListener("blur", onBlur);
      window.removeEventListener("focus", onFocus);
      publish(false);
    }
  };
}
