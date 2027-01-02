import type { ActiveSourceStatus } from "./ActiveSourceCard";

export function activeSourceStatus({
  sourceChoiceRequired,
  sourceBlocked,
  currentLoad,
  activeSourceName,
  activeSourceFamily,
}: {
  sourceChoiceRequired: boolean;
  sourceBlocked: boolean;
  currentLoad: "loading" | "failed" | "ready";
  activeSourceName: string;
  activeSourceFamily: string;
}): { status: ActiveSourceStatus; statusLine: string } {
  if (sourceChoiceRequired) {
    return { status: "choose", statusLine: "Couldn’t read network settings. Choose a model for this session." };
  }
  if (sourceBlocked) {
    return { status: "blocked", statusLine: `Local model required. ${activeSourceName} is off.` };
  }
  if (currentLoad === "loading") return { status: "loading", statusLine: `Loading ${activeSourceName}…` };
  if (currentLoad === "failed") return { status: "failed", statusLine: `Not loaded: ${activeSourceName}` };
  return {
    status: "ready",
    statusLine:
      activeSourceName === activeSourceFamily
        ? `In use: ${activeSourceName}`
        : `In use: ${activeSourceName} · ${activeSourceFamily}`,
  };
}
