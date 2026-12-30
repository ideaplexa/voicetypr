import { SavedConnection } from "@/components/RemoteServerCard";
import { getErrorMessage } from "@/utils/error";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { useCallback, useEffect, useRef, useState } from "react";
import { toast } from "sonner";
import { createLogger } from "@/lib/logger";
import type { DiscoveredRemoteServer } from "./types";

const log = createLogger("models");

function sameConnection(a: SavedConnection, b: SavedConnection) {
  return a.id === b.id && a.host === b.host && a.port === b.port && a.created_at === b.created_at;
}

export interface RemoteServersManager {
  remoteServers: SavedConnection[];
  activeRemoteServer: string | null;
  activeRemoteServerLoaded: boolean;
  sourceChoiceRequired: boolean;
  addServerModalOpen: boolean;
  setAddServerModalOpen: (open: boolean) => void;
  editingServer: SavedConnection | null;
  setEditingServer: (server: SavedConnection | null) => void;
  isRefreshingServers: boolean;
  discoveredServers: DiscoveredRemoteServer[];
  selectedDiscoveredServer: DiscoveredRemoteServer | null;
  setSelectedDiscoveredServer: (server: DiscoveredRemoteServer | null) => void;
  isDiscoveringServers: boolean;
  fetchRemoteServers: () => Promise<void>;
  refreshRemoteServers: () => Promise<void>;
  discoverRemoteServers: (notifyEmpty?: boolean) => Promise<void>;
  fetchActiveRemoteServer: () => Promise<void>;
  handleSelectRemoteServer: (serverId: string) => Promise<void>;
  handleDeselectRemoteServer: () => Promise<void>;
  handleRemoveRemoteServer: (serverId: string) => Promise<void>;
  handleServerAdded: (server: SavedConnection) => void;
  handleAddDiscoveredServer: (server: DiscoveredRemoteServer) => void;
  handleEditServer: (server: SavedConnection) => void;
  clearActiveRemote: () => Promise<void>;
}

export interface UseRemoteServersOptions {
  networkSharingBlocked?: boolean;
  /** Only run the 1.2 s LAN discovery scan when the remote/LAN tab is active. */
  discoverWhenActive?: boolean;
}

export function useRemoteServers({
  networkSharingBlocked = false,
  discoverWhenActive = false,
}: UseRemoteServersOptions = {}): RemoteServersManager {
  const [remoteServers, setRemoteServers] = useState<SavedConnection[]>([]);
  const [activeRemoteServer, setActiveRemoteServer] = useState<string | null>(null);
  const [activeRemoteServerLoaded, setActiveRemoteServerLoaded] = useState(false);
  const [sourceChoiceRequired, setSourceChoiceRequired] = useState(false);
  const activeRead = useRef(0);
  const listRead = useRef<{
    removed: SavedConnection[];
    checked: Map<string, SavedConnection>;
  } | null>(null);
  const statusRead = useRef(0);
  const [addServerModalOpen, setAddServerModalOpen] = useState(false);
  const [editingServer, setEditingServer] = useState<SavedConnection | null>(null);
  const [isRefreshingServers, setIsRefreshingServers] = useState(false);
  const [discoveredServers, setDiscoveredServers] = useState<DiscoveredRemoteServer[]>([]);
  const [selectedDiscoveredServer, setSelectedDiscoveredServer] =
    useState<DiscoveredRemoteServer | null>(null);
  const [isDiscoveringServers, setIsDiscoveringServers] = useState(false);

  const loadServers = useCallback(async (checkStatus: boolean) => {
    const read = { removed: [] as SavedConnection[], checked: new Map<string, SavedConnection>() };
    listRead.current = read;
    const checks = checkStatus ? ++statusRead.current : null;
    if (checkStatus) setIsRefreshingServers(true);
    try {
      const snapshot = await invoke<SavedConnection[]>("list_remote_servers");
      if (read !== listRead.current) return;
      const servers = snapshot.filter((row) => !read.removed.some((old) => sameConnection(row, old)));
      listRead.current = null;
      setRemoteServers(
        servers.map((row) => {
          const checked = read.checked.get(row.id);
          if (!checked || !sameConnection(checked, row)) return row;
          if ((checked.last_checked ?? 0) <= (row.last_checked ?? 0)) return row;
          return { ...row, status: checked.status, model: checked.model, last_checked: checked.last_checked };
        }),
      );
      if (!checkStatus) return;

      // Check each server in parallel - update UI as each responds
      const checkPromises = servers.map(async (server) => {
        try {
          const updated = await invoke<SavedConnection>("check_remote_server_status", {
            serverId: server.id,
          });
          if (checks !== statusRead.current || !sameConnection(server, updated)) return;
          listRead.current?.checked.set(updated.id, updated);
          setRemoteServers((prev) => prev.map((row) => {
            if (!sameConnection(row, server) || (row.last_checked ?? 0) > (updated.last_checked ?? 0)) {
              return row;
            }
            return { ...updated, name: row.name, has_password: row.has_password };
          }));
        } catch (error) {
          log.error(`Failed to check server ${server.id}:`, error);
        }
      });

      // Wait for all checks to complete
      await Promise.all(checkPromises);
    } catch (error) {
      log.error("Failed to refresh remote servers:", error);
    } finally {
      if (read === listRead.current) listRead.current = null;
      if (checks === statusRead.current) setIsRefreshingServers(false);
    }
  }, []);

  const fetchRemoteServers = useCallback(() => loadServers(false), [loadServers]);
  const refreshRemoteServers = useCallback(() => loadServers(true), [loadServers]);

  const discoverRemoteServers = useCallback(
    async (notifyEmpty = false) => {
      if (networkSharingBlocked) {
        setDiscoveredServers([]);
        return;
      }
      setIsDiscoveringServers(true);
      try {
        const discovered = await invoke<DiscoveredRemoteServer[]>("discover_remote_servers", {
          timeoutMs: 1200,
        });
        setDiscoveredServers(discovered);
        if (notifyEmpty && discovered.length === 0) {
          toast.info("No remote Voicetypr devices found. You can still add one manually.");
        }
      } catch (error) {
        log.error("Failed to discover remote Voicetypr devices:", error);
        if (notifyEmpty) {
          toast.error("Failed to scan for remote Voicetypr devices");
        }
      } finally {
        await refreshRemoteServers();
        setIsDiscoveringServers(false);
      }
    },
    [networkSharingBlocked, refreshRemoteServers],
  );

  const fetchActiveRemoteServer = useCallback(async () => {
    const read = ++activeRead.current;
    try {
      const [activeId, required] = await Promise.all([
        invoke<string | null>("get_active_remote_server"),
        invoke<boolean>("source_choice_required"),
      ]);
      if (read !== activeRead.current) return;
      setSourceChoiceRequired(required);
      setActiveRemoteServer(activeId);
      setActiveRemoteServerLoaded(true);
    } catch (error) {
      if (read !== activeRead.current) return;
      setSourceChoiceRequired(true);
      log.error("Failed to fetch active remote server:", error);
    }
  }, []);

  useEffect(() => {
    // On mount: fetch saved list & active selection without running LAN discovery.
    const timeoutId = window.setTimeout(() => {
      void fetchRemoteServers();
      void fetchActiveRemoteServer();
    }, 0);

    return () => window.clearTimeout(timeoutId);
  }, [fetchRemoteServers, fetchActiveRemoteServer]);

  useEffect(() => {
    if (!discoverWhenActive) return;
    const timeoutId = window.setTimeout(() => {
      void discoverRemoteServers();
    }, 0);
    return () => window.clearTimeout(timeoutId);
  }, [discoverWhenActive, discoverRemoteServers]);

  // Note: Status updates are handled via the refreshRemoteServers function
  // which calls check_remote_server_status for each server in parallel
  // and updates the UI immediately as each server responds

  // Refresh active remote server when window gains focus (handles tray menu changes).
  // Deduplicate simultaneous DOM `focus` and Tauri `tauri://focus` notifications.
  useEffect(() => {
    let disposed = false;
    let lastFocusRefreshAt = -Infinity;
    let unlistenTauri: (() => void) | undefined;

    const handleFocus = () => {
      if (disposed) return;
      const now = performance.now();
      if (now - lastFocusRefreshAt < 250) return;
      lastFocusRefreshAt = now;
      void fetchActiveRemoteServer();
      // Refresh server status when user returns to the app
      void refreshRemoteServers();
    };

    window.addEventListener("focus", handleFocus);

    // Also listen for Tauri window focus events
    void listen("tauri://focus", handleFocus).then((fn) => {
      if (disposed) fn();
      else unlistenTauri = fn;
    });

    return () => {
      disposed = true;
      window.removeEventListener("focus", handleFocus);
      unlistenTauri?.();
    };
  }, [fetchActiveRemoteServer, refreshRemoteServers]);

  const handleSelectRemoteServer = useCallback(
    async (serverId: string) => {
      if (serverId === activeRemoteServer) return;

      try {
        await invoke("set_active_remote_server", { serverId });
        await fetchActiveRemoteServer();
        toast.success("Remote Voicetypr selected");
      } catch (error) {
        const message = getErrorMessage(error, "Failed to select remote Voicetypr");
        log.error("Failed to set active remote server:", error);
        toast.error(message);
      }
    },
    [activeRemoteServer, fetchActiveRemoteServer],
  );

  const handleDeselectRemoteServer = useCallback(async () => {
    try {
      await invoke("set_active_remote_server", { serverId: null });
      await fetchActiveRemoteServer();
      toast.success("Remote Voicetypr deselected");
    } catch (error) {
      const message = getErrorMessage(error, "Failed to stop routing to remote Voicetypr");
      log.error("Failed to clear active remote server:", error);
      toast.error(message);
    }
  }, [fetchActiveRemoteServer]);

  const handleRemoveRemoteServer = useCallback(
    async (serverId: string) => {
      try {
        const server = remoteServers.find((row) => row.id === serverId);
        if (!server) throw new Error("This saved connection changed.");
        const { id, host, port, created_at } = server;
        const outcome = await invoke<"removed" | "sharing_state_unsaved">("remove_remote_server", {
          target: { id, host, port, created_at },
        });
        listRead.current?.removed.push(server);
        setRemoteServers((prev) => prev.filter((row) => !sameConnection(row, server)));
        if (outcome === "sharing_state_unsaved") {
          toast.warning(
            "Remote Voicetypr removed. Sharing restarted, but its status couldn’t be saved. Check Settings → Network sharing.",
          );
          await fetchRemoteServers();
        } else {
          toast.success("Remote Voicetypr removed");
        }
      } catch {
        toast.error("Failed to remove remote Voicetypr");
        await fetchRemoteServers();
      } finally {
        await fetchActiveRemoteServer();
      }
    },
    [remoteServers, fetchActiveRemoteServer, fetchRemoteServers],
  );

  const handleServerAdded = useCallback(
    (server: SavedConnection) => {
      setRemoteServers((prev) => {
        // Check if this is an update (server already exists)
        const existingIndex = prev.findIndex((s) => s.id === server.id);
        if (existingIndex >= 0) {
          // Update existing server
          const updated = [...prev];
          updated[existingIndex] = server;
          return updated;
        }
        // Add new server
        return [...prev, server];
      });
      setEditingServer(null);
      // Trigger status refresh for all servers
      refreshRemoteServers();
    },
    [refreshRemoteServers],
  );

  const handleAddDiscoveredServer = useCallback((server: DiscoveredRemoteServer) => {
    setSelectedDiscoveredServer(server);
    setEditingServer(null);
    setAddServerModalOpen(true);
  }, []);

  const handleEditServer = useCallback((server: SavedConnection) => {
    setSelectedDiscoveredServer(null);
    setEditingServer(server);
    setAddServerModalOpen(true);
  }, []);

  const clearActiveRemote = useCallback(async () => {
    try {
      await invoke("set_active_remote_server", { serverId: null });
      await fetchActiveRemoteServer();
    } catch (error) {
      log.error("Failed to clear active remote:", error);
    }
  }, [fetchActiveRemoteServer]);

  return {
    remoteServers,
    activeRemoteServer,
    activeRemoteServerLoaded,
    sourceChoiceRequired,
    addServerModalOpen,
    setAddServerModalOpen,
    editingServer,
    setEditingServer,
    isRefreshingServers,
    discoveredServers,
    selectedDiscoveredServer,
    setSelectedDiscoveredServer,
    isDiscoveringServers,
    fetchRemoteServers,
    refreshRemoteServers,
    discoverRemoteServers,
    fetchActiveRemoteServer,
    handleSelectRemoteServer,
    handleDeselectRemoteServer,
    handleRemoveRemoteServer,
    handleServerAdded,
    handleAddDiscoveredServer,
    handleEditServer,
    clearActiveRemote,
  };
}
