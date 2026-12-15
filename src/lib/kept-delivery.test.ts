import { expect, it } from "vitest";
import { homeNeeds } from "@/lib/home-needs";
import { recoveryCard, retryErrorCard } from "@/pill/feedback";
import type { DictationRecovery } from "@/types/island-events";

it.each(["busy", "target", "paste", "copy", "unsaved", "save"] as const)(
  "shows %s without claiming recognition failed or choosing a different engine",
  delivery_issue => {
    const clip: DictationRecovery = {
      id: "a", kind: "cloud_failed", generation: 9, delivery_issue,
      alt_engine_id: "other", alt_engine_short: "Other", engine_short: "Model", expires_in_ms: 5000,
    };
    const card = recoveryCard(clip, 400);
    const [home] = homeNeeds({
      kept: [{ ...clip, busy: false, remaining_ms: 5000 }],
      status: { label: "Ready", ready: true }, updateVersion: null, accessibilityMissing: false,
    });
    expect(home.title).toEqual(card.title);
    expect(home.title).not.toContain("transcribe");
    expect(home.alternative).toBeUndefined();
    expect(home.action).toEqual({ kind: "retry", id: "a", engine: null });
    expect(card.actions.map(a => a.call)).toEqual([
      { command: "retry_kept_dictation", id: "a", engine: null },
      { command: "discard_kept_dictation", id: "a" },
    ]);
    expect(card.expiresAt).toEqual(5400);
    if (delivery_issue === "save") expect(home.button).toBe("Save");
  },
);

it("warns before a possible second paste", () => {
  const card = retryErrorCard("Check the destination before pasting again");
  expect(card.title).toContain("Check");
  expect(card.actions).toEqual([]);
});

it("never offers another paste after an interrupted dispatch", () => {
  const clip = { id: "a", engine_short: "Model", alt_engine_id: null, alt_engine_short: null, remaining_ms: 5000, busy: false };
  const base = { ...clip, generation: 3, kind: "cloud_failed" as const, expires_in_ms: 5000 };
  const check = recoveryCard({ ...base, delivery_issue: "check" }, 0);
  expect(check.actions.map(a => a.call.command)).toEqual(["discard_kept_dictation"]);
  const [row] = homeNeeds({
    kept: [{ ...clip, delivery_issue: "check" }],
    status: { label: "Ready", ready: true }, updateVersion: null, accessibilityMissing: false,
  });
  expect(row.action).toEqual({ kind: "screen", screen: "history" });
  const restored = recoveryCard({ ...base, delivery_issue: "transcribe_for_history" }, 0);
  expect(restored.actions[0].label).toBe("Transcribe again");
  expect(restored.sub).toContain("History only");
  const incomplete = recoveryCard({
    ...base, delivery_issue: "busy", kind: "incomplete", unsaved: true,
  }, 0);
  expect(incomplete.sub).toContain("may not survive");
});
