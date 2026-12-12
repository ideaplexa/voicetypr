import { afterEach, expect, it } from "vitest";
import { homeNeeds } from "@/lib/home-needs";
import { deliveryError } from "@/lib/kept-delivery";
import { recoveryCard } from "@/pill/feedback";
import { pillHarness } from "@/pill/test-harness";
import type { DictationRecovery } from "@/types/island-events";

const refused = "The original source isn’t available. Reconnect it or choose an on-device model.";
const clip = {
  id: "same", kind: "incomplete", generation: 7, engine_short: "Model",
  alt_engine_short: "Whisper Small", alt_engine_id: "small.en",
  expires_in_ms: 67000, partial: { captured_ms: 5050, disk_full: true },
  source_changed: true,
} satisfies DictationRecovery;

let h: ReturnType<typeof pillHarness>;
afterEach(() => h?.destroy());

it("distinguishes refusal from a decode failure after a Home refresh without rerouting", () => {
  const [row] = homeNeeds({
    kept: [{ ...clip, busy: false, remaining_ms: 67000 }],
    status: { label: "Ready", ready: true }, updateVersion: null, accessibilityMissing: false,
  });
  expect(row.title).toBe("Original source unavailable");
  expect(row.description).toContain("Reconnect");
  expect(row.description).toContain("0:05");
  expect(row.description).toContain("2 more minutes");
  expect(row.action).toEqual({ kind: "retry", id: clip.id, engine: null });
  expect(row.alternative).toEqual({ kind: "retry", id: clip.id, engine: "small.en" });
  expect(deliveryError(refused)).toContain("on-device");
  const failed = recoveryCard({ ...clip, source_changed: false, retry_failed: true }, 0);
  expect(failed.title).toBe("Model couldn't transcribe this");
});

it.each([true, false])("keeps a late source refusal actionable, recovery first: %s", async first => {
  h = pillHarness();
  await h.settle(0);
  const original = h.invoke.getMockImplementation()!;
  let attempt = 0;
  h.invoke.mockImplementation(async command => {
    if (command === "retry_kept_dictation") {
      if (attempt++ === 0) {
        if (first) h.emit("dictation-recovery", clip);
        throw refused;
      }
      return;
    }
    return original(command);
  });
  h.emit("dictation-recovery", { ...clip, source_changed: false, generation: 6 });
  await h.settle(1100);
  const key = '[data-key="recovery:same"]';
  h.get(key + " .act").click();
  await h.settle(350);
  if (!first) h.emit("dictation-recovery", clip);
  await h.settle(1100);
  expect(h.get(key).textContent).toContain("Original source unavailable");
  expect(h.get(key).textContent).toContain("Reconnect");
  expect(h.get(key).textContent).not.toContain("couldn't transcribe");
  expect(h.root.querySelector('[data-key="retry-error"]:not([hidden])')).toBeNull();
  expect(attempt).toBe(1);
  h.get(key + " .act:nth-child(2)").click();
  await h.settle(1000);
  expect(h.invoke).toHaveBeenCalledWith("retry_kept_dictation", { id: "same", engine: "small.en" });
  expect(attempt).toBe(2);
});
