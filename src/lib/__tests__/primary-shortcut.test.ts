import { describe, expect, it } from "vitest";
import { findActivePrimaryBinding, freeOnboardingPrimaryId, isOnboardingPrimaryId, isOnboardingPrimaryRow } from "@/lib/primary-shortcut";
import type { ShortcutBinding } from "@/types/shortcuts";

const binding = (id: string, modifier: "alt" | "control" = "alt"): ShortcutBinding => ({
  id,
  action: "hold_to_record",
  shortcut: "",
  trigger: "hold",
  enabled: true,
  allow_risky_combo: false,
  trigger_kind: "modifier_hold",
  modifier: { modifier, side: "right" },
});

describe("the onboarding primary row", () => {
  it("matches the ids the engine counts as the primary row, as mapping.rs does", () => {
    for (const id of ["onboarding-primary-hold", " onboarding-primary-hold ", "onboarding-primary-hold-2", "onboarding-primary-hold-10"]) {
      expect(isOnboardingPrimaryId(id), id).toBe(true);
    }
    for (const id of ["onboarding-primary-hold-", "onboarding-primary-hold-x", "onboarding-primary-hold2", "onboarding-primary-hold-1-2", "custom-hold", "onboarding-primary-hold-99999999999"]) {
      expect(isOnboardingPrimaryId(id), id).toBe(false);
    }
  });

  it("counts only recording rows as the primary, and mints the next free id beside others", () => {
    const dashboard: ShortcutBinding = { ...binding("onboarding-primary-hold"), action: "open_dashboard", trigger_kind: "combo", modifier: undefined };
    expect(isOnboardingPrimaryRow(dashboard)).toBe(false);
    expect(isOnboardingPrimaryRow(binding("onboarding-primary-hold-3"))).toBe(true);
    expect(freeOnboardingPrimaryId([])).toBe("onboarding-primary-hold");
    expect(freeOnboardingPrimaryId([dashboard, binding("onboarding-primary-hold-2")])).toBe("onboarding-primary-hold-3");
  });

  it("prefers a renamed primary row over an older custom binding, as the engine does", () => {
    const custom = binding("custom-hold", "control");
    const renamed = binding("onboarding-primary-hold-2");
    expect(findActivePrimaryBinding([custom, renamed])).toBe(renamed);
  });
});
