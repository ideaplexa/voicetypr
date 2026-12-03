import { describe, expect, it } from "vitest";
import type { SourceType } from "@/components/onboarding/onboardingTypes";
import { placeInForce, placeToApply, type PlaceExit } from "./placeExits";

const EXITS: PlaceExit[] = ["continue", "back", "skip", "finish-later"];
const DRAFTS: SourceType[] = ["local", "cloud", "remote"];

describe("where dictation runs, leaving Where or Engine", () => {
  it("writes nothing on any exit but Continue", () => {
    for (const exit of EXITS.filter((candidate) => candidate !== "continue")) {
      for (const draft of DRAFTS) expect(placeToApply(exit, draft), `${exit} ${draft}`).toBeNull();
    }
  });

  it("Continue applies this computer or the cloud natively, and another computer writes nothing", () => {
    expect(placeToApply("continue", "local")).toBe("this-computer");
    expect(placeToApply("continue", "cloud")).toBe("cloud");
    expect(placeToApply("continue", "remote")).toBeNull();
  });

  it("names the place in force only once it is read", () => {
    expect(placeInForce({ known: false })).toBeNull();
    expect(placeInForce({ known: true, peer: "peer-1", engine: "cloud" })).toBe("remote");
    expect(placeInForce({ known: true, peer: null, engine: "cloud" })).toBe("cloud");
    expect(placeInForce({ known: true, peer: null, engine: "none" })).toBe("local");
  });
});
