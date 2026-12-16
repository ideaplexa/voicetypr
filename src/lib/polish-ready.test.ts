import { renderHook, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { capabilityGroups } from "@/components/capabilities/capabilityCatalog";
import { usePolishCanRun } from "@/lib/polish-ready";

const invokeMock = vi.hoisted(() => vi.fn());
vi.mock("@tauri-apps/api/core", () => ({ invoke: invokeMock }));

const answer = (value: Record<string, unknown>) =>
  invokeMock.mockImplementation((command: string) => Promise.resolve(command === "get_ai_settings" ? value : null));
const polishBadge = (readiness: ReturnType<typeof usePolishCanRun>) =>
  capabilityGroups(false, readiness).flatMap((group) => group.items).find((item) => item.id === "polish")?.badge;
const settle = async (value: Record<string, unknown>) => {
  answer(value);
  const { result } = renderHook(() => usePolishCanRun());
  await waitFor(() => expect(result.current).not.toBeNull());
  return result.current;
};

describe("usePolishCanRun", () => {
  beforeEach(() => invokeMock.mockReset());

  it.each([
    [{ enabled: true, polishReady: true }, "works", "Works now"],
    [{ enabled: false, polishReady: true }, "turn_on", "Turn on first"],
    [{ enabled: true, polishReady: false }, "needs_provider", "Needs a provider"],
  ] as const)("derives readiness from the selected provider (%j)", async (settings, expected, badge) => {
    const readiness = await settle(settings);
    expect(readiness).toBe(expected);
    expect(polishBadge(readiness)).toBe(badge);
    expect(invokeMock.mock.calls).toEqual([["get_ai_settings"]]);
  });
});
