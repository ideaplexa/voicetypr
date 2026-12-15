import { useSyncExternalStore } from "react";

/** Why the app opened the License page, said once at its top; null when the user came on their own. */
export type LicenseReason = "shortcut-before-trial";

let reason: LicenseReason | null = null;
const listeners = new Set<() => void>();
const set = (next: LicenseReason | null) => {
  if (reason === next) return;
  reason = next;
  for (const listener of listeners) listener();
};

/** The app opens License for this reason; the page says it until the user leaves it. */
export const showLicenseReason = (next: LicenseReason) => set(next);
export const clearLicenseReason = () => set(null);

export function useLicenseReason(): LicenseReason | null {
  return useSyncExternalStore(
    (listener) => {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
    () => reason,
  );
}
