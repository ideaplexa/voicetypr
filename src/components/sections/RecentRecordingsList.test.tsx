import { fireEvent, render, screen } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { TranscriptionHistory } from "@/types";
import { RecentRecordingsList } from "./RecentRecordingsList";

const iconRenders = vi.hoisted(() => ({
  byApp: new Map<string, number>(),
  paths: new Map<string, string | undefined>(),
}));

vi.mock("./RecentRecordingApplicationIcon", () => ({
  RecentRecordingApplicationIcon: ({
    appName,
    fallbackProcessPath,
  }: {
    appName: string;
    fallbackProcessPath?: string;
  }) => {
    iconRenders.paths.set(appName, fallbackProcessPath);
    iconRenders.byApp.set(appName, (iconRenders.byApp.get(appName) ?? 0) + 1);
    return null;
  },
}));

function makeItem(id: string): TranscriptionHistory {
  return {
    id,
    text: `text ${id}`,
    model: "base",
    timestamp: new Date("2026-10-01T09:05:00"),
    writing: { context_hint: { app_name: `App-${id}`, process_path: `/apps/${id}` } },
  } as unknown as TranscriptionHistory;
}

const items = ["a", "b", "c"].map(makeItem);

function renderList(selectedId: string | null, onSelect = vi.fn()) {
  const props = {
    historyLength: items.length,
    filteredHistory: items,
    groupedHistory: { Today: items },
    appPaths: new Map<string, string>(),
    visibleCount: 60,
    onLoadMore: vi.fn(),
    isLoading: false,
    loadError: null,
    hotkey: "Alt+Space",
    recordingMode: "toggle" as const,
    drafts: {},
    readinessStatus: { ready: true, label: "Ready" } as never,
  };
  const view = render(
    <RecentRecordingsList {...props} selectedId={selectedId} onSelect={onSelect} />,
  );
  return {
    onSelect,
    rerender: (next: string | null) =>
      view.rerender(<RecentRecordingsList {...props} selectedId={next} onSelect={onSelect} />),
  };
}

describe("RecentRecordingsList rows", () => {
  beforeEach(() => iconRenders.byApp.clear());

  it("names an old executable stem and borrows that app's newest icon path", () => {
    const old = {
      ...makeItem("old"),
      writing: { context_hint: { app_name: "msedge" } },
    } as unknown as TranscriptionHistory;
    render(
      <RecentRecordingsList
        historyLength={1}
        filteredHistory={[old]}
        groupedHistory={{ Today: [old] }}
        appPaths={new Map([["Microsoft Edge", "/apps/edge"]])}
        visibleCount={60}
        onLoadMore={vi.fn()}
        selectedId={null}
        onSelect={vi.fn()}
        isLoading={false}
        loadError={null}
        hotkey="Alt+Space"
        drafts={{}}
        recordingMode="toggle"
        readinessStatus={{ ready: true, label: "Ready" } as never}
      />,
    );
    expect(screen.getByText("Microsoft Edge")).toBeInTheDocument();
    expect(iconRenders.paths.get("Microsoft Edge")).toBe("/apps/edge");
  });

  it("re-renders only the rows whose selection changed", () => {
    const { rerender } = renderList("a");
    expect(iconRenders.byApp.get("App-c")).toBe(1);
    rerender("b");
    expect(iconRenders.byApp.get("App-a")).toBe(2);
    expect(iconRenders.byApp.get("App-b")).toBe(2);
    expect(iconRenders.byApp.get("App-c")).toBe(1);
    expect(screen.getByText("text b").closest("button")).toHaveAttribute("aria-current", "true");
  });

  it("keeps click and arrow-key navigation working", () => {
    const { onSelect } = renderList("a");
    fireEvent.click(screen.getByText("text b"));
    expect(onSelect).toHaveBeenCalledWith("b");
    const first = screen.getByText("text a").closest("button") as HTMLButtonElement;
    fireEvent.keyDown(first, { key: "ArrowDown" });
    expect(onSelect).toHaveBeenLastCalledWith("b");
    expect(document.activeElement?.id).toBe("history-item-b");
  });
});

it.each([
  ["push_to_talk", "Hold", "while you speak."],
  ["hybrid", "Tap or hold", "to start."],
  ["toggle", "Press", "to start."],
] as const)("words the empty History for %s", (mode, verb, ending) => {
  render(
    <RecentRecordingsList
      historyLength={0}
      filteredHistory={[]}
      groupedHistory={{}}
      appPaths={new Map()}
      visibleCount={60}
      onLoadMore={vi.fn()}
      drafts={{}}
      selectedId={null}
      onSelect={vi.fn()}
      isLoading={false}
      loadError={null}
      hotkey="Alt+Space"
      recordingMode={mode}
      readinessStatus={{ ready: true, label: "Ready" } as never}
    />,
  );
  const line = screen.getByText(/Your dictations will show up here\./);
  expect(line).toHaveTextContent(new RegExp(`here\\. ${verb} `));
  expect(line.textContent?.endsWith(ending)).toBe(true);
});
