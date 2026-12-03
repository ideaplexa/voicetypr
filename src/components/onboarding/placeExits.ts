import type { SourceType } from "@/components/onboarding/onboardingTypes";

/**
 * Where dictation runs, as setup's Where and Engine steps may change it.
 *
 * Two things are saved: the other computer the backend routes to (`peer`) and
 * the engine in settings (`engine`). The radio on Where is only a draft.
 *
 * The rules, which `placeWrites` is the only implementation of:
 * - Continue on Where is the one exit that writes. "This Mac" stops a cloud
 *   engine (read as saved), then ends the route whatever it is; "the cloud" ends the route; "another computer"
 *   writes nothing (the computer is picked, and applied, on Engine).
 * - Back, Skip and Finish later, from Where or Engine, write nothing. A pick
 *   still in flight is dropped, and the screen goes back to the place in force.
 * - A pick on Engine (a computer, a key, a download) is its own commit.
 *
 * So no exit can leave a cloud engine or another computer in force that the
 * user did not choose, and nothing the user did not continue is ever saved.
 */
export type Applied =
  | { known: false }
  | { known: true; peer: string | null; engine: "local" | "cloud" | "none" };

export type PlaceExit = "continue" | "back" | "skip" | "finish-later";

export type PlaceWrite = "stop-cloud" | "end-route";

/** The writes an exit from Where makes, in order. Engine's exits other than Continue use the same rules. */
export function placeWrites(exit: PlaceExit, draft: SourceType, applied: Applied): PlaceWrite[] {
  if (exit !== "continue" || draft === "remote") return [];
  const writes: PlaceWrite[] = [];
  // The cloud stops first, so a route that then fails to end leaves the computer in use, never the cloud.
  if (draft === "local" && (!applied.known || applied.engine === "cloud")) writes.push("stop-cloud");
  // Always: a route set elsewhere (the tray) since the screen last read it ends too.
  writes.push("end-route");
  return writes;
}

/** The place in force, which the screen shows again after an exit that writes nothing. */
export function placeInForce(applied: Applied): SourceType | null {
  if (!applied.known) return null;
  if (applied.peer) return "remote";
  return applied.engine === "cloud" ? "cloud" : "local";
}
