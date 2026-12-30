import { ModelInfo, isCloudModel } from "../types";

const CLOUD_SPEED_FALLBACK = 8;
const CLOUD_ACCURACY_FALLBACK = 9;

export const isDownloadCancellation = (error: unknown) =>
  String(error).toLowerCase().includes("cancelled") ||
  String(error).toLowerCase().includes("canceled");

export const getErrorText = (error: unknown) =>
  error instanceof Error ? error.message : String(error);

/** A download error as a fixed class for the logs: the raw text can hold file paths. */
export const downloadErrorClass = (text: string) => {
  const lower = text.toLowerCase();
  const classes: [string, string[]][] = [
    ["cancelled", ["cancelled", "canceled"]],
    ["verification_failed", ["verification", "checksum", "sha256", "did not confirm", "hash"]],
    ["disk_full", ["no space", "disk full", "not enough space", "storage"]],
    ["permission_denied", ["permission", "access is denied", "read-only"]],
    ["network", ["network", "timed out", "timeout", "connect", "dns", "http", "request", "rate limit"]],
    ["sidecar", ["sidecar"]],
    ["unavailable", ["not available", "unknown"]],
  ];
  return classes.find(([, words]) => words.some((word) => lower.includes(word)))?.[0] ?? "other";
};

export const createDownloadRequestId = () => {
  if (typeof crypto !== "undefined" && typeof crypto.randomUUID === "function") {
    return crypto.randomUUID();
  }

  return `${Date.now()}-${Math.random().toString(36).slice(2)}`;
};

const getSpeedScore = (model: ModelInfo) =>
  model.speed_score ?? (isCloudModel(model) ? CLOUD_SPEED_FALLBACK : 0);

const getAccuracyScore = (model: ModelInfo) =>
  model.accuracy_score ?? (isCloudModel(model) ? CLOUD_ACCURACY_FALLBACK : 0);

const getSizeValue = (model: ModelInfo) =>
  isCloudModel(model) ? Number.POSITIVE_INFINITY : (model.size ?? Number.POSITIVE_INFINITY);

function calculateBalancedScore(model: ModelInfo): number {
  const speed = getSpeedScore(model);
  const accuracy = getAccuracyScore(model);
  // Weighted average: 40% speed, 60% accuracy
  return ((speed * 0.4 + accuracy * 0.6) / 10) * 100;
}

export function sortModels(
  models: [string, ModelInfo][],
  sortBy: "balanced" | "speed" | "accuracy" | "size" = "balanced",
): [string, ModelInfo][] {
  return [...models].sort(([, a], [, b]) => {
    switch (sortBy) {
      case "speed":
        return getSpeedScore(b) - getSpeedScore(a);
      case "accuracy":
        return getAccuracyScore(a) - getAccuracyScore(b);
      case "size":
        if (isCloudModel(a) && isCloudModel(b)) return 0;
        if (isCloudModel(a)) return 1;
        if (isCloudModel(b)) return -1;
        return getSizeValue(a) - getSizeValue(b);
      case "balanced":
      default:
        return calculateBalancedScore(b) - calculateBalancedScore(a);
    }
  });
}

const failuresShownOnScreen = new Map<string, number>();

export const failureToastAllowed = (modelName: string) => !failuresShownOnScreen.get(modelName);

/** A setup screen that shows these models' failed downloads itself claims them, so no toast repeats it; the returned release ends the claim. */
export function showDownloadFailuresOnScreen(modelNames: readonly string[]): () => void {
  for (const name of modelNames) {
    failuresShownOnScreen.set(name, (failuresShownOnScreen.get(name) ?? 0) + 1);
  }
  return () => {
    for (const name of modelNames) {
      const left = (failuresShownOnScreen.get(name) ?? 1) - 1;
      if (left > 0) failuresShownOnScreen.set(name, left);
      else failuresShownOnScreen.delete(name);
    }
  };
}
