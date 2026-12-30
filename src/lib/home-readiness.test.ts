import { describe, expect, it } from "vitest";
import { homeNeeds } from "@/lib/home-needs";
import { homeStatus } from "@/lib/home-readiness";

type Input = Parameters<typeof homeStatus>[0];
const ready: Input = {
  model: "parakeet-tdt-0.6b-v3",
  engine: "parakeet",
  modelAvailable: true,
  canRecord: true,
  remoteSelected: false,
  remoteAvailable: null,
  remoteLabel: null,
  downloadProgress: null,
  licenseValid: true,
  licenseStatus: "licensed",
  hasMicrophonePermission: true,
};
const needs = (input: Partial<Input>) =>
  homeNeeds({
    kept: [],
    updateVersion: null,
    status: homeStatus({ ...ready, canRecord: false, ...input }),
    accessibilityMissing: false,
  });

describe("Home's license states", () => {
  it.each([
    ["none", "Start your free trial", "Start trial"],
    ["expired", "Trial ended", "Open license"],
    ["check_failed", "Couldn't verify your license", "Recheck"],
  ])("tells %s apart", (licenseStatus, title, button) => {
    expect(needs({ licenseValid: false, licenseStatus })).toEqual([
      expect.objectContaining({ id: "license", title, button, action: { kind: "screen", screen: "license", source: undefined } }),
    ]);
  });

  it("asks for nothing while the license is still being checked", () => {
    for (const source of [
      {},
      { model: "soniox", engine: "soniox" },
      { remoteSelected: true, remoteAvailable: true },
    ]) {
      expect(needs({ licenseValid: false, licenseStatus: null, ...source })).toEqual([]);
    }
    expect(homeStatus({ ...ready, canRecord: false, licenseValid: false, licenseStatus: null })).toMatchObject({
      label: "Checking your license…",
      pending: true,
    });
  });

  it("still names a missing source while the license is being checked", () => {
    const [row] = needs({ licenseValid: false, licenseStatus: null, modelAvailable: false });
    expect(row).toMatchObject({ id: "source", title: "No model yet" });
  });

  it("never blames the source for a recheck of a valid license", () => {
    expect(needs({})).toEqual([]);
  });
});
