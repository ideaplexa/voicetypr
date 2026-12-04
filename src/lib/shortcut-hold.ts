import { invoke } from "@tauri-apps/api/core";
import { createLogger } from "@/lib/logger";

const log = createLogger("shortcut-hold");

/** Renewal period; the backend drops a hold that is not renewed within two minutes. */
const RENEW_MS = 60_000;

let holders = 0;
let held = false;
let renewal: ReturnType<typeof setInterval> | undefined;

async function send(next: boolean) {
  try {
    await invoke("hold_shortcuts", { held: next });
  } catch {
    log.error(`Could not ${next ? "hold" : "release"} shortcuts for a hotkey field`);
  }
}

/**
 * Shortcuts are held only while a field captures and Voicetypr has focus. The
 * backend also releases the hold when the window loses focus, so regaining
 * focus always asks again, and each renewal rechecks focus.
 */
function sync(force = false) {
  const next = holders > 0 && document.hasFocus();
  if (next === held && !force) return;
  held = next;
  clearInterval(renewal);
  renewal = next ? setInterval(() => sync(true), RENEW_MS) : undefined;
  void send(next);
}

const onFocus = () => sync(true);
const onBlur = () => sync();

/**
 * While any hotkey field captures keys in the focused Voicetypr window, every
 * shortcut is held: a press goes to the field and fires nothing. Returns the
 * release for this field.
 */
export function holdShortcuts(): () => void {
  holders += 1;
  if (holders === 1) {
    window.addEventListener("focus", onFocus);
    window.addEventListener("blur", onBlur);
  }
  sync();
  let released = false;
  return () => {
    if (released) return;
    released = true;
    holders -= 1;
    if (holders === 0) {
      window.removeEventListener("focus", onFocus);
      window.removeEventListener("blur", onBlur);
    }
    sync();
  };
}
