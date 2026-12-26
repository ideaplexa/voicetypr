import { act, renderHook } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { TranscriptionHistory } from "@/types";
import {
  useRecentRecordings,
  useRecordingVerification,
} from "@/components/sections/useRecentRecordings";

const invokeMock = vi.fn();

vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => invokeMock(...args),
}));

vi.mock("@/components/sections/useRecentRecordingsActions", () => ({
  useRecentRecordingsActions: () => ({}),
}));

function item(id: string, timestamp: unknown): TranscriptionHistory {
  // Malformed persisted data can violate the declared Date type.
  return { id, text: id, model: "base", ...(timestamp === undefined ? {} : { timestamp }) } as TranscriptionHistory;
}

describe("History timestamp recovery", () => {
  it.each(["", "garbage", "123", undefined])("keeps %s in an Unknown date group after dated entries", async (timestamp) => {
    const bad = item("bad", timestamp);
    const dated = item("dated", new Date("2026-10-01T10:00:00Z"));
    const history = [bad, dated];
    const { result } = renderHook(() => useRecentRecordings({ history }));
    await act(async () => {});
    expect(result.current.filteredHistory.map((entry) => entry.id)).toEqual(["dated", "bad"]);
    const groupKeys = Object.keys(result.current.groupedHistory);
    expect(groupKeys[groupKeys.length - 1]).toBe("Unknown date");
    expect(result.current.groupedHistory["Unknown date"]).toEqual([bad]);
    expect(history).toEqual([bad, dated]);
    act(() => result.current.setDateFilter("last7"));
    expect(result.current.filteredHistory).not.toContain(bad);
  });

  it("sorts unknown dates behind all valid dates before pagination", async () => {
    const dated = Array.from({ length: 60 }, (_, index) =>
      item(`dated-${index}`, new Date(Date.UTC(2026, 9, 1, 0, index))),
    );
    const history = [item("bad", new Date("garbage")), ...dated];
    const { result } = renderHook(() => useRecentRecordings({ history }));
    await act(async () => {});
    expect(result.current.filteredHistory[0].id).toBe("dated-59");
    expect(result.current.groupedHistory["Unknown date"]).toBeUndefined();
    act(() => result.current.setVisibleCount(120));
    expect(result.current.groupedHistory["Unknown date"]).toHaveLength(1);
  });
});

function recorded(id: string, filename = `${id}.wav`): TranscriptionHistory {
  return {
    ...item(id, new Date("2026-10-01T10:00:00Z")),
    recording_file: filename,
  };
}

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason?: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

describe("selected recording verification", () => {
  beforeEach(() => {
    invokeMock.mockReset();
  });

  it("makes no call when the selected row has no recording file", async () => {
    const row = item("plain", new Date("2026-10-01T10:00:00Z"));
    const { result } = renderHook(() =>
      useRecordingVerification({ selectedId: row.id, history: [row] }),
    );
    await act(async () => {});
    expect(invokeMock).not.toHaveBeenCalled();
    expect(result.current).toEqual({ verified: false, checked: false });
  });

  it("ignores stale replies during rapid A/B/A selection changes", async () => {
    const checks = [deferred<boolean>(), deferred<boolean>(), deferred<boolean>()];
    let call = 0;
    invokeMock.mockImplementation((cmd: string) => {
      if (cmd !== "check_recording_exists") return Promise.resolve(null);
      return checks[call++].promise;
    });
    const rows = [recorded("a"), recorded("b")];
    const props = { selectedId: "a", history: rows };
    const { result, rerender } = renderHook(
      ({ selectedId, history }) => useRecordingVerification({ selectedId, history }),
      { initialProps: props },
    );
    await act(async () => {});
    rerender({ ...props, selectedId: "b" });
    await act(async () => {});
    rerender({ ...props, selectedId: "a" });
    await act(async () => {});
    expect(invokeMock.mock.calls.map(([, args]) => args)).toEqual([
      { filename: "a.wav" },
      { filename: "b.wav" },
      { filename: "a.wav" },
    ]);

    await act(async () => checks[2].resolve(true));
    expect(result.current).toEqual({ verified: true, checked: true });
    await act(async () => {
      checks[0].resolve(false);
      checks[1].resolve(false);
    });
    expect(result.current).toEqual({ verified: true, checked: true });
  });

  it("does not reuse a result when the same row id changes filename", async () => {
    const first = deferred<boolean>();
    const second = deferred<boolean>();
    invokeMock
      .mockImplementationOnce(() => first.promise)
      .mockImplementationOnce(() => second.promise);
    const firstRows = [recorded("row", "before.wav")];
    const secondRows = [recorded("row", "after.wav")];
    const { result, rerender } = renderHook(
      ({ history }) => useRecordingVerification({ selectedId: "row", history }),
      { initialProps: { history: firstRows } },
    );
    await act(async () => first.resolve(true));
    expect(result.current).toEqual({ verified: true, checked: true });

    rerender({ history: secondRows });
    expect(result.current).toEqual({ verified: false, checked: false });
    await act(async () => second.resolve(false));
    expect(result.current).toEqual({ verified: false, checked: true });
    expect(invokeMock.mock.calls.map(([, args]) => args)).toEqual([
      { filename: "before.wav" },
      { filename: "after.wav" },
    ]);
  });

  it("re-checks after history replacement without flickering while the recheck is pending", async () => {
    const first = deferred<boolean>();
    const second = deferred<boolean>();
    invokeMock
      .mockImplementationOnce(() => first.promise)
      .mockImplementationOnce(() => second.promise);
    const firstRows = [recorded("row")];
    const replacementRows = [firstRows[0]];
    const { result, rerender } = renderHook(
      ({ history }) => useRecordingVerification({ selectedId: "row", history }),
      { initialProps: { history: firstRows } },
    );
    await act(async () => first.resolve(true));
    expect(result.current).toEqual({ verified: true, checked: true });

    rerender({ history: replacementRows });
    await act(async () => {});
    expect(invokeMock).toHaveBeenCalledTimes(2);
    expect(result.current).toEqual({ verified: true, checked: true });
    await act(async () => second.resolve(false));
    expect(result.current).toEqual({ verified: false, checked: true });
  });

  it("keeps a missing file distinct from a failed check and logs no filename", async () => {
    const missing = deferred<boolean>();
    invokeMock.mockImplementationOnce(() => missing.promise);
    const missingRows = [recorded("missing")];
    const missingHook = renderHook(
      ({ history }) => useRecordingVerification({ selectedId: "missing", history }),
      { initialProps: { history: missingRows } },
    );
    await act(async () => missing.resolve(false));
    expect(missingHook.result.current).toEqual({ verified: false, checked: true });
    missingHook.unmount();

    const errorSpy = vi.spyOn(console, "error").mockImplementation(() => undefined);
    const failed = deferred<boolean>();
    invokeMock.mockImplementationOnce(() => failed.promise);
    const failedRows = [recorded("failed")];
    const failedHook = renderHook(() =>
      useRecordingVerification({ selectedId: "failed", history: failedRows }),
    );
    await act(async () => failed.reject(new Error("backend unavailable")));
    expect(failedHook.result.current).toEqual({ verified: false, checked: false });
    expect(errorSpy.mock.calls).toEqual([["Failed to verify saved recording availability"]]);
    errorSpy.mockRestore();
  });
});
