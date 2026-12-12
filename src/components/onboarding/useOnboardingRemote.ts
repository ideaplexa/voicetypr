import type { SavedConnection } from "@/components/RemoteServerCard";
import {
  isRemoteServerOnline,
  type DiscoveredRemoteServer,
} from "@/components/onboarding/onboardingTypes";
import type { NativePlace, PlaceOutcome } from "@/components/onboarding/placeExits";
import { createLogger } from "@/lib/logger";
import { invoke } from "@tauri-apps/api/core";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { toast } from "sonner";

const log = createLogger("onboarding");

export function useOnboardingRemote({
  preparation,
  active,
  confirmRemote,
  restoreRemoteSource,
}: {
  preparation: { reapplyLanguage: () => Promise<void> };
  active: boolean;
  confirmRemote: () => void;
  restoreRemoteSource: () => void;
}) {
  // Every source the user picks is a new choice; remote work that finishes
  // after a newer choice changes nothing on screen.
  const sourceChoice = useRef(0);
  // The computer the screen means as the route, null for none.
  const intendedRoute = useRef<string | null>(null);
  // Peer activations sent and not yet answered.
  const queuedRemote = useRef(0);
  // Remote adds, activations and route repairs still running.
  const pendingRemoteNow = useRef(0);
  // Bumped by every route change, so a refresh that read the route before one keeps its hands off.
  const routeChanges = useRef(0);
  // One route change at a time, in the order asked, so the backend ends on the newest choice.
  const routeQueue = useRef<Promise<unknown>>(Promise.resolve());
  // The other computer the backend routes to: undefined until read, null for none.
  const [appliedPeer, setAppliedPeer] = useState<string | null | undefined>(undefined);
  const [remoteServers, setRemoteServers] = useState<SavedConnection[]>([]);
  const [activeRemoteServerId, setActiveRemoteServerId] = useState<string | null>(null);
  const [isLoadingRemoteServers, setIsLoadingRemoteServers] = useState(false);
  const [showAddRemoteModal, setShowAddRemoteModal] = useState(false);
  const [discoveredRemoteServers, setDiscoveredRemoteServers] = useState<DiscoveredRemoteServer[]>(
    [],
  );
  const [selectedDiscoveredServer, setSelectedDiscoveredServer] =
    useState<DiscoveredRemoteServer | null>(null);
  const [sourceRestored, setSourceRestored] = useState(false);
  // Back and Continue wait while any remote add or selection is on its way to the backend.
  const [pendingRemote, setPendingRemote] = useState(0);
  // The choice the add-by-address dialog was opened under.
  const dialogChoice = useRef(0);

  const enqueueRouteChange = <T>(work: () => Promise<T>) => {
    routeChanges.current += 1;
    const next = routeQueue.current
      .catch(() => undefined)
      .then(work)
      .finally(() => {
        routeChanges.current += 1;
      });
    routeQueue.current = next;
    return next;
  };

  const setRoute = (serverId: string | null) =>
    enqueueRouteChange(() =>
      invoke("set_active_remote_server", { serverId }).then(
        (result) => {
          if (serverId === null) intendedRoute.current = null;
          setAppliedPeer(serverId);
          return result;
        },
        async (error: unknown) => {
          // A failed change may still have moved the backend's route: show what it is now,
          // but keep the route to fall back on, so a failed pick is never retried as its own rollback.
          const live = await invoke<string | null>("get_active_remote_server").catch(
            () => undefined,
          );
          if (live !== undefined) setAppliedPeer(live ?? null);
          throw error;
        },
      ),
    );

  // A place from Where, applied natively in the same queue as every other route change.
  const applyPlace = (place: NativePlace) =>
    enqueueRouteChange(() => invoke<PlaceOutcome>("apply_dictation_place", { place }));

  const activeRemoteServer = useMemo(
    () => remoteServers.find((server) => server.id === activeRemoteServerId) ?? null,
    [activeRemoteServerId, remoteServers],
  );

  const loadRemoteServers = useCallback(async () => {
    setIsLoadingRemoteServers(true);
    const choice = sourceChoice.current;
    const changes = routeChanges.current;
    try {
      const [savedServers, activeServer, discoveredServers] = await Promise.all([
        invoke<SavedConnection[]>("list_remote_servers"),
        invoke<string | null>("get_active_remote_server"),
        invoke<DiscoveredRemoteServer[]>("discover_remote_servers", { timeoutMs: 1200 }).catch(
          (error) => {
            log.error("[OnboardingDesktop] Failed to discover remote servers:", error);
            return [] as DiscoveredRemoteServer[];
          },
        ),
      ]);
      const discoveredCandidates = discoveredServers.filter(
        (server) =>
          !savedServers.some((saved) => saved.host === server.host && saved.port === server.port),
      );

      // A refresh that started before a newer choice, or races a selection, keeps the screen's own route.
      if (
        choice === sourceChoice.current &&
        changes === routeChanges.current &&
        pendingRemoteNow.current === 0
      ) {
        intendedRoute.current = activeServer;
        setActiveRemoteServerId(activeServer);
        setAppliedPeer(activeServer);
      }
      setRemoteServers(savedServers);
      setDiscoveredRemoteServers(discoveredCandidates);

      const refreshedServers = await Promise.all(
        savedServers.map(async (server) => {
          try {
            return await invoke<SavedConnection>("check_remote_server_status", {
              serverId: server.id,
            });
          } catch (error) {
            log.error(`[OnboardingDesktop] Failed to refresh remote server ${server.id}:`, error);
            return server;
          }
        }),
      );

      setRemoteServers(refreshedServers);
    } catch (error) {
      log.error("[OnboardingDesktop] Failed to load remote servers:", error);
    } finally {
      setIsLoadingRemoteServers(false);
    }
  }, []);

  useEffect(() => {
    if (!active) return;
    void (async () => {
      await Promise.resolve();
      await loadRemoteServers();
    })();
  }, [active, loadRemoteServers]);

  useEffect(() => {
    let cancelled = false;
    const changes = routeChanges.current;
    void invoke<string | null>("get_active_remote_server")
      .finally(() => {
        if (!cancelled) setSourceRestored(true);
      })
      .then((serverId) => {
        // What the backend routes to is recorded whatever the radio shows meanwhile: it is
        // the route a failed selection falls back to, unless a route change came after the read.
        if (!cancelled)
          setAppliedPeer((known) => (known === undefined ? (serverId ?? null) : known));
        if (!cancelled && changes === routeChanges.current)
          intendedRoute.current = serverId ?? null;
        if (!cancelled && serverId && sourceChoice.current === 0) {
          setActiveRemoteServerId(serverId);
          restoreRemoteSource();
        }
      })
      .catch((error) => {
        log.error("[OnboardingDesktop] Failed to restore active remote server:", error);
      });
    return () => {
      cancelled = true;
    };
  }, [restoreRemoteSource]);

  const whilePending = async <T>(work: () => Promise<T>) => {
    pendingRemoteNow.current += 1;
    setPendingRemote((count) => count + 1);
    try {
      return await work();
    } finally {
      pendingRemoteNow.current -= 1;
      setPendingRemote((count) => count - 1);
    }
  };

  /** Activates a peer for the choice `choice`; false when a newer choice came first. */
  const activateRemote = (serverId: string, choice: number) =>
    whilePending(async () => {
      queuedRemote.current += 1;
      let accepted = false;
      let failure: unknown = null;
      try {
        await setRoute(serverId);
        accepted = choice === sourceChoice.current;
      } catch (error) {
        failure = error;
      } finally {
        queuedRemote.current -= 1;
      }
      if (accepted) {
        intendedRoute.current = serverId;
        void preparation
          .reapplyLanguage()
          .catch(() => toast.error("Could not save your language. Try again."));
      } else if (queuedRemote.current === 0) {
        // A late or failed selection puts the backend back on the screen's route,
        // unless a newer one is queued; Back and Continue wait for it.
        await setRoute(intendedRoute.current).catch((error) =>
          log.error("[OnboardingDesktop] Failed to restore the network route:", error),
        );
      }
      if (failure) throw failure;
      return accepted;
    });

  const acceptRemoteSource = () => {
    sourceChoice.current += 1;
    confirmRemote();
  };

  const selectRemoteServer = async (serverId: string) => {
    const server = remoteServers.find((candidate) => candidate.id === serverId);
    if (!isRemoteServerOnline(server)) {
      toast.error("Remote Voicetypr is not online yet");
      return;
    }

    const choice = ++sourceChoice.current;
    try {
      if (!(await activateRemote(serverId, choice))) return;
    } catch (error) {
      log.error("[OnboardingDesktop] Failed to activate remote server:", error);
      if (choice === sourceChoice.current) toast.error("Couldn’t select that computer. Try again.");
      return;
    }
    setActiveRemoteServerId(serverId);
    acceptRemoteSource();
    toast.success("Remote Voicetypr selected");
  };

  /** `choice` is the source choice the add started under; a newer one keeps the peer listed but not active. */
  const handleRemoteServerAdded = (server: SavedConnection, choice: number) => {
    setRemoteServers((prev) => {
      const existingIndex = prev.findIndex((candidate) => candidate.id === server.id);
      if (existingIndex >= 0) {
        const updated = [...prev];
        updated[existingIndex] = server;
        return updated;
      }
      return [...prev, server];
    });
    setDiscoveredRemoteServers((prev) =>
      prev.filter(
        (candidate) => !(candidate.host === server.host && candidate.port === server.port),
      ),
    );
    void loadRemoteServers();
    if (choice !== sourceChoice.current) return false;
    setActiveRemoteServerId(server.id);
    acceptRemoteSource();
    const current = sourceChoice.current;
    void activateRemote(server.id, current).catch((error) => {
      log.error("[OnboardingDesktop] Failed to activate remote server:", error);
      if (current !== sourceChoice.current) return;
      setActiveRemoteServerId(intendedRoute.current);
      toast.error("Remote Voicetypr was added, but could not be selected");
    });
    return true;
  };

  const openAddDialog = (server: DiscoveredRemoteServer | null) => {
    dialogChoice.current = sourceChoice.current;
    setSelectedDiscoveredServer(server);
    setShowAddRemoteModal(true);
  };

  const handleAddDiscoveredRemoteServer = async (server: DiscoveredRemoteServer) => {
    if (server.auth_required) {
      openAddDialog(server);
      return;
    }

    // The newest click wins, whichever add finishes first.
    const choice = ++sourceChoice.current;
    try {
      const added = await whilePending(() =>
        invoke<SavedConnection>("add_remote_server", {
          host: server.host,
          port: server.port,
          password: null,
          name: server.name,
        }),
      );
      if (handleRemoteServerAdded(added, choice)) toast.success(`${server.name} selected`);
    } catch (error) {
      log.error("[OnboardingDesktop] Failed to add discovered remote server:", error);
      toast.error(error instanceof Error ? error.message : "Failed to add remote Voicetypr");
    }
  };

  return {
    appliedPeer,
    sourceRestored,
    selectingRemote: pendingRemote > 0,
    activeRemoteServerOnline: isRemoteServerOnline(activeRemoteServer),
    hasPendingRemoteNow: () => pendingRemoteNow.current > 0,
    readSourceChoice: () => sourceChoice.current,
    nextSourceChoice: () => ++sourceChoice.current,
    invalidateSourceChoice: () => {
      sourceChoice.current += 1;
    },
    setRoute,
    applyPlace,
    adoptRoutePeer: (peer: string | null) => {
      intendedRoute.current = peer;
      setAppliedPeer(peer);
      setActiveRemoteServerId(peer);
    },
    clearActiveRemote: () => setActiveRemoteServerId(null),
    remote: {
      remoteServers,
      discoveredRemoteServers,
      activeRemoteServerId,
      isLoadingRemoteServers,
      showAddRemoteModal,
      selectedDiscoveredServer,
      onLoadRemoteServers: loadRemoteServers,
      onOpenAddServer: () => openAddDialog(null),
      onAddDiscovered: (server: DiscoveredRemoteServer) => {
        void handleAddDiscoveredRemoteServer(server);
      },
      onSelectRemote: (serverId: string) => {
        void selectRemoteServer(serverId);
      },
      onServerAdded: (server: SavedConnection) => {
        handleRemoteServerAdded(server, dialogChoice.current);
      },
      onAddModalOpenChange: (open: boolean) => {
        // An add still running when the dialog is dismissed only lists the computer.
        if (!open) dialogChoice.current = -1;
        setShowAddRemoteModal(open);
        if (!open) {
          setSelectedDiscoveredServer(null);
        }
      },
    },
  };
}
