import { invoke } from "@tauri-apps/api/core";

/**
 * While a hotkey field captures keys in the focused Voicetypr window, every
 * shortcut is held in the native engine: a press reaches the field and fires
 * nothing, and the in-window fallback stands aside too. The backend refuses a
 * hold without focus, releases it when the window loses focus, and lets it
 * lapse unless renewed, so it is renewed here and re-sent when focus returns.
 */
const RENEW_MS = 60_000;

let holders = 0;
let renewal: ReturnType<typeof setInterval> | undefined;

function publish(active: boolean): void {
  clearInterval(renewal);
  renewal = active ? setInterval(() => publish(document.hasFocus()), RENEW_MS) : undefined;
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
