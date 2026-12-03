import { describe, expect, it } from "vitest";
import type { SourceType } from "@/components/onboarding/onboardingTypes";
import { placeInForce, placeWrites, type Applied, type PlaceExit } from "./placeExits";

const EXITS: PlaceExit[] = ["continue", "back", "skip", "finish-later"];
const DRAFTS: SourceType[] = ["local", "cloud", "remote"];
const APPLIED: Applied[] = [
  { known: false },
  ...(["local", "cloud", "none"] as const).flatMap((engine) =>
    [null, "peer-1"].map((peer) => ({ known: true as const, peer, engine })),
  ),
];
const every = EXITS.flatMap((exit) => DRAFTS.flatMap((draft) => APPLIED.map((applied) => ({ exit, draft, applied }))));

/** What is in force after the writes succeed. */
const after = (applied: Applied, writes: string[]) =>
  applied.known
    ? { peer: writes.includes("end-route") ? null : applied.peer, engine: writes.includes("stop-cloud") ? "none" : applied.engine }
    : null;

describe("where dictation runs, leaving Where or Engine", () => {
  it("writes nothing on any exit but Continue", () => {
    for (const { exit, draft, applied } of every.filter((c) => c.exit !== "continue")) {
      expect(placeWrites(exit, draft, applied), `${exit} ${draft}`).toEqual([]);
    }
  });

  it("Continue on this Mac leaves neither another computer nor the cloud in force", () => {
    for (const applied of APPLIED) {
      const writes = placeWrites("continue", "local", applied);
      const state = after(applied, writes);
      if (state) expect(state).toMatchObject({ peer: null });
      if (state) expect(state.engine).not.toBe("cloud");
      else expect(writes).toEqual(["stop-cloud", "end-route"]);
    }
  });

  it("ends the route on Continue even when the screen read none, so a route set elsewhere never survives", () => {
    const none: Applied = { known: true, peer: null, engine: "local" };
    expect(placeWrites("continue", "local", none)).toEqual(["end-route"]);
    expect(placeWrites("continue", "cloud", none)).toEqual(["end-route"]);
  });

  it("stops the cloud before ending a route, so a failed route never falls to the cloud", () => {
    for (const { draft, applied } of every.filter((c) => c.exit === "continue")) {
      const writes = placeWrites("continue", draft, applied);
      if (writes.length === 2) expect(writes).toEqual(["stop-cloud", "end-route"]);
    }
  });

  it("Continue on the cloud ends any route and keeps the engine; another computer writes nothing", () => {
    for (const applied of APPLIED) {
      expect(placeWrites("continue", "cloud", applied)).not.toContain("stop-cloud");
      expect(placeWrites("continue", "remote", applied)).toEqual([]);
      expect(placeWrites("continue", "cloud", applied)).toEqual(["end-route"]);
    }
  });

  it("names the place in force only once it is read", () => {
    expect(placeInForce({ known: false })).toBeNull();
    expect(placeInForce({ known: true, peer: "peer-1", engine: "cloud" })).toBe("remote");
    expect(placeInForce({ known: true, peer: null, engine: "cloud" })).toBe("cloud");
    expect(placeInForce({ known: true, peer: null, engine: "none" })).toBe("local");
  });
});
