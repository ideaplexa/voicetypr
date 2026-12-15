import type { SourceType } from "@/components/onboarding/onboardingTypes";
import type { SpeechModelEngine } from "@/types";

/**
 * Where dictation runs, as setup's Where and Engine steps may change it.
 *
 * Two things are saved: the other computer the backend routes to (`peer`) and
 * the engine in settings. The radio on Where is only a draft.
 *
 * Which exit writes is decided here and nowhere else:
 * - Continue on Where applies the place on screen through one native call,
 *   `apply_dictation_place` (src-tauri/src/commands/place.rs). It runs the steps
 *   under one lock in a fixed order and answers with what is in force afterwards.
 *   "This computer" stops a cloud engine, then ends any route. "The cloud" ends
 *   any route. "Another computer" writes nothing (the computer is picked on Engine).
 * - Back, Skip and Finish later, from Where or Engine, write nothing. A pick
 *   still in flight is dropped, and the screen goes back to the place in force.
 * - A pick on Engine (a computer, a key, a download) is its own commit.
 */
export type Applied =
  | { known: false }
  | { known: true; peer: string | null; engine: "local" | "cloud" | "none" };

export type PlaceExit = "continue" | "back" | "skip" | "finish-later";

/** The place the native call applies; the window never sequences these writes itself. */
export type NativePlace = "this-computer" | "cloud";

/** What `apply_dictation_place` answers: what is in force, and the step that failed, if any. */
export interface PlaceOutcome {
  failed: "stop-cloud" | "end-route" | null;
  peer: string | null;
  cloud: boolean;
  /** The engine and model as saved after the call, for this window to take as they are. */
  model: string;
  engine: SpeechModelEngine;
}

/** The native place an exit from Where applies, or null when the exit writes nothing. */
export function placeToApply(exit: PlaceExit, draft: SourceType): NativePlace | null {
  if (exit !== "continue" || draft === "remote") return null;
  return draft === "local" ? "this-computer" : "cloud";
}

/** The place in force, which the screen shows again after an exit that writes nothing. */
export function placeInForce(applied: Applied): SourceType | null {
  if (!applied.known) return null;
  if (applied.peer) return "remote";
  return applied.engine === "cloud" ? "cloud" : "local";
}
