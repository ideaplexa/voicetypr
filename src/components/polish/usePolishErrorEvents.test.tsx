import { renderHook } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { useEnhancementsStore } from "@/state/enhancements";
import { usePolishErrorEvents } from "./usePolishErrorEvents";

const handlers = vi.hoisted(() => new Map<string, (payload: unknown) => void>());
vi.mock("@/hooks/useTauriEvent", () => ({
  useTauriEvent: (name: string, handler: (payload: unknown) => void) => handlers.set(name, handler),
}));

describe("usePolishErrorEvents", () => {
  beforeEach(() => useEnhancementsStore.getState().clearPolishError());

  it("asks for one of the latest models when the provider rejects the saved one", () => {
    renderHook(() => usePolishErrorEvents());
    handlers.get("enhancing-failed")?.({ category: "invalid_model", message: "invalid model" });
    expect(useEnhancementsStore.getState().polishError?.message).toBe(
      "Choose one of the latest models in Polish settings.",
    );
  });

  it("keeps other failure messages", () => {
    renderHook(() => usePolishErrorEvents());
    handlers.get("enhancing-failed")?.({ category: "service_unavailable", message: "AI service unavailable" });
    expect(useEnhancementsStore.getState().polishError?.message).toBe("AI service unavailable");
  });

  it("treats a local-agent sign-in failure as an auth error", () => {
    renderHook(() => usePolishErrorEvents());
    handlers.get("enhancing-failed")?.({
      category: "cli_auth_required",
      message: "Sign in required — run agy login",
    });
    expect(useEnhancementsStore.getState().polishError).toEqual({
      kind: "auth",
      message: "Sign in required — run agy login",
    });
  });
});
