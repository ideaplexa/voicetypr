import { act, renderHook, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { useRemoteServers } from "./useRemoteServers";

const { invoke, error, warning } = vi.hoisted(() => ({ invoke: vi.fn(), error: vi.fn(), warning: vi.fn() }));
vi.mock("@tauri-apps/api/core", () => ({ invoke }));
vi.mock("@tauri-apps/api/event", () => ({ listen: async () => () => {} }));
vi.mock("sonner", () => ({ toast: { error, warning, success: vi.fn() } }));

const a = { id: "a", host: "fixture-a", port: 1, created_at: 10 };
const b = { id: "b", host: "fixture-b", port: 2, created_at: 20 };

describe("removing a saved computer", () => {
  let active: string | null;
  let rows: (typeof a)[];
  let refuse: boolean;
  let sharingStateUnsaved: boolean;
  let switchAfterCommit: boolean;
  let selectionReply: Promise<void> | undefined;

  beforeEach(() => {
    vi.clearAllMocks();
    active = a.id;
    rows = [a, b];
    refuse = false;
    sharingStateUnsaved = false;
    switchAfterCommit = false;
    selectionReply = undefined;
    invoke.mockImplementation(async (command: string, args?: { target?: typeof a; serverId?: string | null }) => {
      switch (command) {
        case "list_remote_servers": return rows.map((row) => ({ ...row, name: row.id }));
        case "check_remote_server_status": return rows.find((row) => row.id === args?.serverId);
        case "get_active_remote_server": return active;
        case "source_choice_required": return false;
        case "discover_remote_servers": return [];
        case "set_active_remote_server":
          active = args?.serverId ?? null;
          return selectionReply;
        case "remove_remote_server": {
          const target = args?.target ?? rows.find((row) => row.id === args?.serverId);
          if (!target || refuse || !rows.some((row) => row.id === target.id && row.port === target.port &&
              row.host === target.host && row.created_at === target.created_at)) {
            throw new Error("refused");
          }
          rows = rows.filter((row) => row.id !== target.id);
          if (target.id === active) active = null;
          if (switchAfterCommit) active = b.id;
          return sharingStateUnsaved ? "sharing_state_unsaved" : "removed";
        }
        default: throw new Error("unexpected command");
      }
    });
  });

  async function mounted(initial = a.id) {
    active = initial;
    const { result } = renderHook(useRemoteServers);
    await waitFor(() => {
      expect(result.current.remoteServers).toHaveLength(2);
      expect(result.current.activeRemoteServer).toBe(initial);
    });
    return result;
  }

  it("reports the committed removal separately from a sharing flag save failure", async () => {
    const result = await mounted();
    sharingStateUnsaved = true;
    await act(() => result.current.handleRemoveRemoteServer(a.id));
    expect(result.current.activeRemoteServer).toBeNull();
    expect(result.current.remoteServers.map((row) => row.id)).toEqual([b.id]);
    expect(invoke.mock.calls.filter(([name]) => name === "remove_remote_server")).toHaveLength(1);
    expect(warning).toHaveBeenCalledWith(expect.stringMatching(/removed.+Sharing restarted.+saved.+Network sharing/));
    expect(error).not.toHaveBeenCalled();
  });

  it.each(["fetchRemoteServers", "refreshRemoteServers"] as const)("ignores a late %s after removal", async (load) => {
    const result = await mounted();
    let release!: () => void;
    invoke.mockImplementationOnce(() => new Promise((resolve) => { release = () => resolve([a, b]); }));
    let pending!: Promise<void>;
    await act(async () => { pending = result.current[load](); });
    await act(() => result.current.handleRemoveRemoteServer(a.id));
    invoke.mockClear();
    await act(async () => {
      release();
      await pending;
    });
    expect(result.current.remoteServers.map((row) => row.id)).toEqual([b.id]);
    expect(result.current.isRefreshingServers).toBe(false);
    expect(invoke).not.toHaveBeenCalledWith("check_remote_server_status", { serverId: a.id });
  });

  it.each(["success", "sharing warning", "refusal"])("keeps an edited B’s pending status on A removal: %s", async (outcome) => {
    const result = await mounted();
    sharingStateUnsaved = outcome === "sharing warning";
    refuse = outcome === "refusal";
    const edited = { ...b, host: "edited", name: "edited", created_at: 21, status: "Unknown" as const };
    rows = [a, edited];
    let release!: () => void;
    invoke.mockResolvedValueOnce(rows).mockResolvedValueOnce(a).mockImplementationOnce(
      () => new Promise((resolve) => { release = () => resolve({ ...edited, status: "Online" }); }),
    );
    await act(async () => { result.current.handleServerAdded(edited); });
    await act(() => result.current.handleRemoveRemoteServer(a.id));
    expect(result.current.isRefreshingServers).toBe(true);
    await act(async () => { release(); });
    expect(result.current.remoteServers.find((row) => row.id === b.id)).toMatchObject({
      host: edited.host, created_at: edited.created_at, status: "Online",
    });
    expect(result.current.isRefreshingServers).toBe(false);
  });

  it.each([
    { change: {}, keepCheck: true },
    { change: { status: "Offline", last_checked: 23 }, keepCheck: false },
    { change: { status: "Offline", last_checked: 22 }, keepCheck: false },
    { change: { host: "replacement" }, keepCheck: false },
    { change: { port: 3 }, keepCheck: false },
    { change: { created_at: 21 }, keepCheck: false },
  ])("keeps a newer check only for the unchanged row in a late list: $change", async ({ change, keepCheck }) => {
    const result = await mounted();
    const snapshot = { ...b, name: "renamed", has_password: true, status: "Unknown", last_checked: 0, ...change };
    const checked = { ...b, name: "original", status: "Online", model: "current", last_checked: 22 };
    let finishCheck!: () => void;
    let finishList!: () => void;
    invoke.mockResolvedValueOnce(rows).mockResolvedValueOnce(a)
      .mockImplementationOnce(() => new Promise((resolve) => { finishCheck = () => resolve(checked); }))
      .mockImplementationOnce(() => new Promise((resolve) => { finishList = () => resolve([snapshot]); }));
    let refresh!: Promise<void>;
    let quick!: Promise<void>;
    await act(async () => { refresh = result.current.refreshRemoteServers(); });
    await act(async () => { quick = result.current.fetchRemoteServers(); });
    await act(async () => { finishCheck(); await refresh; });
    expect(result.current.isRefreshingServers).toBe(false);
    expect(result.current.remoteServers[1].status).toBe("Online");
    await act(async () => { finishList(); await quick; });
    expect(result.current.remoteServers).toEqual([
      keepCheck ? { ...snapshot, status: "Online", model: "current", last_checked: 22 } : snapshot,
    ]);
  });

  it("accepts a later nonoverlapping list even if the clock moved back", async () => {
    const result = await mounted();
    const next = { ...b, status: "Offline", last_checked: 19 };
    invoke.mockResolvedValueOnce([{ ...b, status: "Online", last_checked: 22 }])
      .mockResolvedValueOnce([next]);
    await act(() => result.current.fetchRemoteServers());
    await act(() => result.current.fetchRemoteServers());
    expect(result.current.remoteServers).toEqual([next]);
  });

  it("keeps a replacement and its refresh indicator when an older status arrives", async () => {
    const result = await mounted();
    const delayStatus = () => {
      const snapshot = [...rows];
      let release!: () => void;
      invoke.mockResolvedValueOnce(snapshot).mockImplementationOnce(
        () => new Promise((resolve) => { release = () => resolve({ ...snapshot[0], status: "Online" }); }),
      );
      const pending = result.current.refreshRemoteServers();
      return async () => {
        release();
        await pending;
      };
    };
    let finishOld!: () => Promise<void>;
    let finishNew!: () => Promise<void>;
    await act(async () => { finishOld = delayStatus(); });
    rows = [{ ...a, created_at: 11 }, b];
    await act(() => result.current.handleRemoveRemoteServer(a.id));
    await act(async () => { finishNew = delayStatus(); });
    await act(finishOld);
    expect(result.current.remoteServers[0]).toEqual(rows[0]);
    expect(result.current.isRefreshingServers).toBe(true);
    await act(finishNew);
    expect(result.current.remoteServers[0]).toMatchObject({ ...rows[0], status: "Online" });
    expect(result.current.isRefreshingServers).toBe(false);
  });

  it.each(["select", "clear"])("a late %s reply cannot overwrite the current choice after removal", async (action) => {
    const result = await mounted(b.id);
    let release!: () => void;
    selectionReply = new Promise<void>((resolve) => { release = resolve; });
    const pending = action === "select"
      ? result.current.handleSelectRemoteServer(a.id)
      : result.current.handleDeselectRemoteServer();
    expect(active).toBe(action === "select" ? a.id : null);
    switchAfterCommit = true;
    await act(() => result.current.handleRemoveRemoteServer(a.id));
    expect(result.current.activeRemoteServer).toBe(b.id);
    await act(async () => {
      release();
      await pending;
    });
    expect(result.current.activeRemoteServer).toBe(b.id);
  });

  it.each(["active", "already switched", "switch during reply"])("uses only the clicked row: %s", async (order) => {
    const result = await mounted();
    if (order === "already switched") active = b.id;
    switchAfterCommit = order === "switch during reply";
    await act(() => result.current.handleRemoveRemoteServer(a.id));
    expect(active).toBe(order === "active" ? null : b.id);
    expect(result.current.activeRemoteServer).toBe(active);
    expect(result.current.remoteServers.map((row) => row.id)).toEqual([b.id]);
    expect(invoke).toHaveBeenCalledWith("remove_remote_server", { target: a });
    expect(invoke).not.toHaveBeenCalledWith("set_active_remote_server", { serverId: null });
    expect(error).not.toHaveBeenCalled();
  });

  it.each(["save refusal", "same ID replacement"])("does not pre-clear on %s", async (reason) => {
    const result = await mounted();
    if (reason === "save refusal") refuse = true;
    else rows = [{ ...a, port: 3 }, b];
    await act(() => result.current.handleRemoveRemoteServer(a.id));
    expect(active).toBe(a.id);
    expect(result.current.activeRemoteServer).toBe(a.id);
    expect(result.current.remoteServers[0].port).toBe(rows[0].port);
    expect(invoke).not.toHaveBeenCalledWith("set_active_remote_server", { serverId: null });
    expect(error).toHaveBeenCalledOnce();
  });

  it("does not run LAN discovery on mount unless remote tab is active", async () => {
    await mounted();
    expect(invoke).not.toHaveBeenCalledWith("discover_remote_servers", expect.anything());

    const { rerender, unmount } = renderHook(
      ({ active }: { active: boolean }) => useRemoteServers({ discoverWhenActive: active }),
      { initialProps: { active: false } },
    );
    await waitFor(() => expect(invoke).toHaveBeenCalledWith("list_remote_servers"));
    expect(invoke).not.toHaveBeenCalledWith("discover_remote_servers", expect.anything());

    rerender({ active: true });
    await waitFor(() =>
      expect(invoke).toHaveBeenCalledWith("discover_remote_servers", { timeoutMs: 1200 }),
    );
    unmount();
  });
});
