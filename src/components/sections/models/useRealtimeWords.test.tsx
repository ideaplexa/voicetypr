import { act, renderHook, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { useRealtimeWords } from "@/components/sections/models/useRealtimeWords";
import type { ActiveStreamCapabilities, AppSettings } from "@/types";

const mocks = vi.hoisted(() => ({
  invoke: vi.fn<(command: string) => Promise<ActiveStreamCapabilities>>(),
  handlers: new Map<string, (event: { payload: unknown }) => void>(),
  unlisten: vi.fn(),
  settings: { transcription_mode: "live_preview" } as Partial<AppSettings>,
}));
vi.mock("@tauri-apps/api/core", () => ({ invoke: mocks.invoke }));
vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(async (event: string, handler: (event: { payload: unknown }) => void) => {
    mocks.handlers.set(event, handler);
    return () => {
      mocks.handlers.delete(event);
      mocks.unlisten();
    };
  }),
}));
vi.mock("@/contexts/SettingsContext", () => ({
  useSettings: () => ({ settings: mocks.settings }),
}));

function capabilities(streams: boolean): ActiveStreamCapabilities {
  return {
    active_engine: "parakeet",
    transcription_mode: "live_preview",
    eou_model_downloaded: false,
    eou_model_path: null,
    eou_chunk_ms: 320,
    capabilities: {
      supports_streaming: streams,
      supports_committed_prefix: streams,
      supports_tentative_tail: streams,
      supports_endpointing: streams,
      final_only: !streams,
    },
  };
}
function sourceChanged() {
  act(() => mocks.handlers.get("sharing-status-changed")?.({ payload: { refresh: true } }));
}

describe("useRealtimeWords active source", () => {
  beforeEach(() => {
    mocks.handlers.clear();
    mocks.settings = { transcription_mode: "live_preview" };
    mocks.invoke.mockReset().mockResolvedValue(capabilities(true));
  });

  it("stays loading until the first capability answer", async () => {
    let resolveCapabilities!: (value: ActiveStreamCapabilities) => void;
    mocks.invoke.mockImplementationOnce(
      () =>
        new Promise((resolve) => {
          resolveCapabilities = resolve;
        }),
    );
    const { result } = renderHook(() => useRealtimeWords("parakeet", "tdt"));
    expect(result.current.isLoading).toBe(true);
    await act(async () => resolveCapabilities(capabilities(true)));
    expect(result.current.isLoading).toBe(false);
    expect(result.current.streams).toBe(true);
  });

  it("refreshes on remote selection and deselection without local model changes", async () => {
    const { result, unmount } = renderHook(() => useRealtimeWords("parakeet", "tdt"));
    await waitFor(() => expect(result.current.realtimeOn).toBe(true));
    mocks.invoke.mockResolvedValueOnce(capabilities(false));
    sourceChanged();
    expect(result.current.streams).toBe(false);
    await waitFor(() => expect(mocks.invoke).toHaveBeenCalledTimes(2));
    expect(result.current.realtimeOn).toBe(false);
    sourceChanged();
    await waitFor(() => expect(result.current.realtimeOn).toBe(true));
    unmount();
    expect(mocks.unlisten).toHaveBeenCalledTimes(2);
  });

  it("ignores an older local response arriving after the remote response", async () => {
    let resolveLocal!: (value: ActiveStreamCapabilities) => void;
    mocks.invoke.mockImplementationOnce(
      () =>
        new Promise((resolve) => {
          resolveLocal = resolve;
        }),
    );
    const { result } = renderHook(() => useRealtimeWords("parakeet", "tdt"));
    mocks.invoke.mockResolvedValueOnce(capabilities(false));
    sourceChanged();
    await waitFor(() => expect(mocks.invoke).toHaveBeenCalledTimes(2));
    await act(async () => resolveLocal(capabilities(true)));
    expect(result.current.streams).toBe(false);
  });

  it("clears the previous model's streaming state while the new source loads", async () => {
    const { result, rerender } = renderHook(({ model }) => useRealtimeWords("parakeet", model), {
      initialProps: { model: "tdt" },
    });
    await waitFor(() => expect(result.current.streams).toBe(true));
    let resolveNext!: (value: ActiveStreamCapabilities) => void;
    mocks.invoke.mockImplementationOnce(
      () =>
        new Promise((resolve) => {
          resolveNext = resolve;
        }),
    );
    rerender({ model: "other" });
    await waitFor(() => expect(mocks.invoke).toHaveBeenCalledTimes(2));
    expect(result.current.streams).toBe(false);
    expect(result.current.realtimeOn).toBe(false);
    expect(result.current.isLoading).toBe(true);
    await act(async () => resolveNext(capabilities(false)));
    expect(result.current.isLoading).toBe(false);
    expect(result.current.streams).toBe(false);
  });

  it("ignores responses from the previous local engine/model", async () => {
    let resolveOld!: (value: ActiveStreamCapabilities) => void;
    mocks.invoke.mockImplementationOnce(
      () =>
        new Promise((resolve) => {
          resolveOld = resolve;
        }),
    );
    const { result, rerender } = renderHook(({ model }) => useRealtimeWords("parakeet", model), {
      initialProps: { model: "tdt" },
    });
    mocks.invoke.mockResolvedValueOnce(capabilities(false));
    rerender({ model: "other" });
    await waitFor(() => expect(mocks.invoke).toHaveBeenCalledTimes(2));
    await act(async () => resolveOld(capabilities(true)));
    expect(result.current.streams).toBe(false);
  });

  it("re-queries on a language switch and ignores the older response arriving late", async () => {
    mocks.settings = { ...mocks.settings, speech_language: "en" };
    let resolveEnglish!: (value: ActiveStreamCapabilities) => void;
    mocks.invoke.mockImplementationOnce(
      () =>
        new Promise((resolve) => {
          resolveEnglish = resolve;
        }),
    );
    const { result, rerender } = renderHook(() => useRealtimeWords("assemblyai", "assemblyai"));
    mocks.invoke.mockResolvedValueOnce(capabilities(false));
    mocks.settings = { ...mocks.settings, speech_language: "bn" };
    rerender();
    await waitFor(() => expect(mocks.invoke).toHaveBeenCalledTimes(2));
    expect(mocks.invoke).toHaveBeenLastCalledWith("get_active_stream_capabilities");
    await act(async () => resolveEnglish(capabilities(true)));
    expect(result.current.streams).toBe(false);
  });

  it.each([
    ["openai", "openai_realtime_streaming"],
    ["gemini", "gemini_live_streaming"],
  ] as const)("re-queries after %s opt-in changes and Rust saves it", async (engine, key) => {
    mocks.invoke.mockResolvedValue(capabilities(false));
    const { result, rerender } = renderHook(() => useRealtimeWords(engine, engine));
    await waitFor(() => expect(mocks.invoke).toHaveBeenCalledTimes(1));
    mocks.settings = { ...mocks.settings, [key]: true };
    rerender();
    await waitFor(() => expect(mocks.invoke).toHaveBeenCalledTimes(2));
    mocks.invoke.mockResolvedValueOnce(capabilities(true));
    act(() => mocks.handlers.get("settings-changed")?.({ payload: null }));
    await waitFor(() => expect(result.current.streams).toBe(true));
  });
});

describe("useRealtimeWords on Windows ONNX Parakeet", () => {
  beforeEach(() => {
    mocks.handlers.clear();
    mocks.settings = { transcription_mode: "live_preview" };
    mocks.invoke.mockReset();
  });

  // Rust answers this way for V3 and Ultra on an admitted CPU, and final-only otherwise.
  it.each([true, false])("follows the backend's streaming answer (%s)", async (admitted) => {
    mocks.invoke.mockResolvedValue(capabilities(admitted));
    const { result } = renderHook(() => useRealtimeWords("parakeet", "parakeet-ultra"));
    await waitFor(() => expect(mocks.invoke).toHaveBeenCalledTimes(1));
    await waitFor(() => expect(result.current.streams).toBe(admitted));
    expect(result.current.realtimeOn).toBe(admitted);
  });
});
