import { describe, it, expect, vi, beforeEach } from "vitest";
import { renderHook, act, waitFor } from "@testing-library/react";
import { useAllProviderModels } from "./useProviderModels";
import { invoke } from "@tauri-apps/api/core";
import type { AIProviderModel } from "@/types/providers";

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(),
}));

const mockModels = [
  {
    id: "gpt-6-luna",
    name: "GPT-6 Luna",
    recommended: true,
    reasoning: true,
    contextWindow: 1050000,
    costInput: 0.1,
    costOutput: 0.5,
  },
  { id: "gpt-6.1-sol", name: "GPT-6.1 Sol", recommended: true },
];

describe("useAllProviderModels", () => {
  beforeEach(() => {
    vi.clearAllMocks();
  });

  it("manages models for multiple providers", async () => {
    const geminiModels = [{ id: "gemini-3.8-flash", name: "Gemini 3.8 Flash", recommended: true }];

    (invoke as ReturnType<typeof vi.fn>).mockImplementation((_cmd, args) => {
      if ((args as { provider: string })?.provider === "openai") return Promise.resolve(mockModels);
      if ((args as { provider: string })?.provider === "gemini")
        return Promise.resolve(geminiModels);
      return Promise.resolve([]);
    });

    const { result } = renderHook(() => useAllProviderModels());

    await act(async () => {
      await result.current.fetchModels("openai");
      await result.current.fetchModels("gemini");
    });

    expect(result.current.getModels("openai")).toEqual(mockModels);
    expect(result.current.getModels("gemini")).toEqual(geminiModels);
  });

  it("returns empty array for unknown provider", () => {
    const { result } = renderHook(() => useAllProviderModels());

    expect(result.current.getModels("unknown")).toEqual([]);
  });

  it("tracks loading state per provider", async () => {
    let resolveOpenAI: (value: unknown) => void;
    const openaiPromise = new Promise((resolve) => {
      resolveOpenAI = resolve;
    });

    (invoke as ReturnType<typeof vi.fn>).mockImplementation((_cmd, args) => {
      if ((args as { provider: string })?.provider === "openai") return openaiPromise;
      return Promise.resolve([]);
    });

    const { result } = renderHook(() => useAllProviderModels());

    act(() => {
      result.current.fetchModels("openai");
    });

    expect(result.current.isLoading("openai")).toBe(true);
    expect(result.current.isLoading("gemini")).toBe(false);

    await act(async () => {
      resolveOpenAI!(mockModels);
      await openaiPromise;
    });

    await waitFor(() => {
      expect(result.current.isLoading("openai")).toBe(false);
    });
  });

  it("tracks errors per provider", async () => {
    (invoke as ReturnType<typeof vi.fn>).mockImplementation((_cmd, args) => {
      if ((args as { provider: string })?.provider === "openai")
        return Promise.reject(new Error("OpenAI error"));
      return Promise.resolve([]);
    });

    const { result } = renderHook(() => useAllProviderModels());

    await act(async () => {
      await result.current.fetchModels("openai");
    });

    expect(result.current.getError("openai")).toBe("OpenAI error");
    expect(result.current.getError("gemini")).toBeNull();
  });

  it("clears models for specific provider", async () => {
    (invoke as ReturnType<typeof vi.fn>).mockResolvedValue(mockModels);

    const { result } = renderHook(() => useAllProviderModels());

    await act(async () => {
      await result.current.fetchModels("openai");
    });

    expect(result.current.getModels("openai")).toHaveLength(2);

    act(() => {
      result.current.clearModels("openai");
    });

    expect(result.current.getModels("openai")).toEqual([]);
  });

  it("deduplicates concurrent non-forced fetches", async () => {
    let resolveModels!: (models: typeof mockModels) => void;
    vi.mocked(invoke).mockReturnValue(
      new Promise((resolve) => {
        resolveModels = resolve;
      }),
    );
    const { result } = renderHook(() => useAllProviderModels());
    let firstFetch!: Promise<unknown>;
    let secondFetch!: Promise<unknown>;

    act(() => {
      firstFetch = result.current.fetchModels("openai");
      secondFetch = result.current.fetchModels("openai");
    });

    await waitFor(() => expect(invoke).toHaveBeenCalledTimes(1));
    await act(async () => {
      resolveModels(mockModels);
      await Promise.all([firstFetch, secondFetch]);
    });
    expect(result.current.getModels("openai")).toEqual(mockModels);
  });

  it.each(["success", "failure"])(
    "forced refresh supersedes an in-flight request's stale %s and finalizer",
    async (outcome) => {
      let resolveOld!: (models: AIProviderModel[]) => void;
      let rejectOld!: (error: Error) => void;
      let resolveRefresh!: (models: AIProviderModel[]) => void;
      vi.mocked(invoke)
        .mockImplementationOnce(
          () =>
            new Promise((resolve, reject) => {
              resolveOld = resolve;
              rejectOld = reject;
            }),
        )
        .mockImplementationOnce(
          () =>
            new Promise((resolve) => {
              resolveRefresh = resolve;
            }),
        );
      const refreshedModels = [
        { id: "new-account-model", name: "New account model", recommended: false },
      ];
      const { result } = renderHook(() => useAllProviderModels());
      let oldFetch!: Promise<AIProviderModel[]>;
      let refreshFetch!: Promise<AIProviderModel[]>;

      act(() => {
        oldFetch = result.current.fetchModels("claude-code");
      });
      await waitFor(() => expect(invoke).toHaveBeenCalledTimes(1));
      act(() => {
        refreshFetch = result.current.fetchModels("claude-code", undefined, { force: true });
      });
      await waitFor(() => expect(invoke).toHaveBeenCalledTimes(2));

      await act(async () => {
        if (outcome === "success") {
          resolveOld([{ id: "stale-model", name: "Stale model", recommended: false }]);
        } else rejectOld(new Error("stale discovery failed"));
        await oldFetch;
      });
      expect(result.current.getModels("claude-code")).toEqual([]);
      expect(result.current.getError("claude-code")).toBeNull();
      expect(result.current.isLoading("claude-code")).toBe(true);

      await act(async () => {
        resolveRefresh(refreshedModels);
        await refreshFetch;
      });
      expect(result.current.getModels("claude-code")).toEqual(refreshedModels);
      expect(result.current.getError("claude-code")).toBeNull();
      expect(result.current.isLoading("claude-code")).toBe(false);
    },
  );

  it("retains usable models when a forced refresh fails", async () => {
    vi.mocked(invoke)
      .mockResolvedValueOnce(mockModels)
      .mockRejectedValueOnce(new Error("CLI model discovery failed"));
    const { result } = renderHook(() => useAllProviderModels());

    await act(async () => {
      await result.current.fetchModels("claude-code");
    });
    await act(async () => {
      await result.current.fetchModels("claude-code", undefined, { force: true });
    });

    expect(result.current.getModels("claude-code")).toEqual(mockModels);
    expect(result.current.getError("claude-code")).toBe("CLI model discovery failed");
    expect(result.current.isLoading("claude-code")).toBe(false);
  });
});

describe("initial-load model cancellation", () => {
  it.each(["success", "failure"])(
    "keeps replacement models after a canceled request's late %s",
    async (outcome) => {
      let resolveOld!: (value: unknown) => void;
      let rejectOld!: (reason: Error) => void;
      vi.mocked(invoke).mockImplementationOnce(
        () =>
          new Promise((resolve, reject) => {
            resolveOld = resolve;
            rejectOld = reject;
          }),
      );
      const { result } = renderHook(() => useAllProviderModels());
      const controller = new AbortController();
      act(() => {
        void result.current.fetchModels("openai", controller.signal);
      });
      act(() => controller.abort());
      vi.mocked(invoke).mockResolvedValueOnce(mockModels);
      await act(async () => {
        await result.current.fetchModels("openai");
      });
      await act(async () => {
        if (outcome === "success") resolveOld([{ id: "stale-model" }]);
        else rejectOld(new Error("stale error"));
      });
      expect(result.current.getModels("openai")).toEqual(mockModels);
      expect(result.current.getError("openai")).toBeNull();
      expect(result.current.isLoading("openai")).toBe(false);
    },
  );
});
