import { getErrorMessage } from "@/utils/error";

const UPDATE_CHANGED_ERROR_PREFIX = "Available update changed from ";
const UPDATE_NOT_AVAILABLE_ERROR = "No update is currently available";

export function readStorageKey(key: string, onWarn: (error: unknown) => void): string | null {
  try {
    return localStorage.getItem(key);
  } catch (error) {
    onWarn(error);
    return null;
  }
}

export function writeStorageKey(key: string, value: string, onWarn: (error: unknown) => void): void {
  try {
    localStorage.setItem(key, value);
  } catch (error) {
    onWarn(error);
  }
}

export type StaleInstallReason = "changed" | "unavailable";

export function classifyStaleInstallError(error: unknown): StaleInstallReason | null {
  const errorMessage = getErrorMessage(error, "");
  if (errorMessage.startsWith(UPDATE_CHANGED_ERROR_PREFIX)) return "changed";
  if (errorMessage === UPDATE_NOT_AVAILABLE_ERROR) return "unavailable";
  return null;
}

export type StaleRefreshOutcome<TUpdate> =
  | { kind: "update"; update: TUpdate }
  | { kind: "current" }
  | { kind: "error" }
  | { kind: "store" }
  | { kind: "skipped" }
  | { kind: "stale" };

export type StaleRefreshDecision<TUpdate> =
  | { kind: "reprompt"; update: TUpdate; toast: { level: "info"; message: string } }
  | { kind: "toast"; toast: { level: "info" | "error"; message: string }; clearOffer?: boolean }
  | { kind: "none" };

export function decideStaleRefreshAction<TUpdate extends { version: string }>(
  outcome: StaleRefreshOutcome<TUpdate>,
  staleVersion: string,
  allowRefreshRetry: boolean,
): StaleRefreshDecision<TUpdate> {
  switch (outcome.kind) {
    case "update":
      if (allowRefreshRetry && outcome.update.version !== staleVersion) {
        return {
          kind: "reprompt",
          update: outcome.update,
          toast: { level: "info", message: `Update ${outcome.update.version} is now available.` },
        };
      }
      if (outcome.update.version !== staleVersion) {
        return {
          kind: "toast",
          toast: {
            level: "info",
            message: `Update ${outcome.update.version} is now available. Try installing again.`,
          },
        };
      }
      return {
        kind: "toast",
        clearOffer: true,
        toast: {
          level: "error",
          message: "A newer update is available, but checking for it returned the old version. Try again shortly.",
        },
      };
    case "current":
      return { kind: "toast", toast: { level: "info", message: "You're on the latest version!" } };
    case "store":
      return {
        kind: "toast",
        toast: { level: "info", message: "Updates are handled by Microsoft Store" },
      };
    case "error":
      return {
        kind: "toast",
        toast: {
          level: "error",
          message: "A newer update is available, but checking for it failed. Try again.",
        },
      };
    default:
      return { kind: "none" };
  }
}
