import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { useCallback, useEffect, useMemo, useSyncExternalStore } from "react";
import { updateService } from "@/services/updateService";
import { createLogger } from "@/lib/logger";
import type { ToggleRoute } from "@/types/recording-toggle";

const log = createLogger("recording");

export type RecordingState =
  | "idle"
  | "starting"
  | "recording"
  | "stopping"
  | "transcribing"
  | "error";

interface RecordingSnapshot {
  state: RecordingState;
  error: string | null;
}

interface UseRecordingOptions {
  /**
   * When false, keeps the shared recording listener alive and reads live state
   * via getters without re-rendering the calling component on state transitions.
   */
  subscribe?: boolean;
}

interface UseRecordingReturn {
  state: RecordingState;
  error: string | null;
  startRecording: () => Promise<boolean>;
  stopRecording: () => Promise<void>;
  /** Hotkey-source toggle; the backend cancels a pending start before reading state. */
  toggleRecording: () => Promise<ToggleRoute | null>;
  isActive: boolean;
}

const getCommandErrorMessage = (err: unknown, fallback: string) => {
  if (err instanceof Error && err.message.trim()) {
    return err.message;
  }
  if (typeof err === "string" && err.trim()) {
    return err;
  }
  return fallback;
};

const INITIAL_SNAPSHOT: RecordingSnapshot = { state: "idle", error: null };

let snapshot: RecordingSnapshot = INITIAL_SNAPSHOT;
const storeListeners = new Set<() => void>();
let activeConsumers = 0;
let teardownListeners: (() => void) | null = null;
let sawEvent = false;

function setSnapshot(next: RecordingSnapshot) {
  if (snapshot.state === next.state && snapshot.error === next.error) {
    return;
  }
  const prevState = snapshot.state;
  snapshot = next;
  if (prevState !== next.state) {
    const isActive = next.state !== "idle" && next.state !== "error";
    updateService.setSessionActive(isActive);
  }
  storeListeners.forEach((listener) => listener());
}

function getRecordingSnapshot(): RecordingSnapshot {
  return snapshot;
}

function subscribeRecordingStore(listener: () => void): () => void {
  storeListeners.add(listener);
  return () => {
    storeListeners.delete(listener);
  };
}

const noopSubscribe = () => () => undefined;
const getStaticSnapshot = () => INITIAL_SNAPSHOT;

function retainRecordingListeners(): () => void {
  activeConsumers += 1;
  if (activeConsumers === 1) {
    teardownListeners = startRecordingListeners();
  }

  let released = false;
  return () => {
    if (released) return;
    released = true;
    activeConsumers = Math.max(0, activeConsumers - 1);
    if (activeConsumers === 0) {
      teardownListeners?.();
      teardownListeners = null;
      sawEvent = false;
      snapshot = INITIAL_SNAPSHOT;
    }
  };
}

function startRecordingListeners(): () => void {
  let disposed = false;
  let unsubscribers: Array<() => void> = [];
  sawEvent = false;

  // Check initial state on mount by requesting current state
  void invoke<{ state: RecordingState; error: string | null }>("get_current_recording_state")
    .then((currentState) => {
      if (disposed || sawEvent || !currentState || typeof currentState.state !== "string") {
        return;
      }
      log.debug("[Recording Hook] Initial state:", currentState);
      setSnapshot({ state: currentState.state, error: currentState.error ?? null });
    })
    .catch((err) => {
      if (!disposed) {
        log.error("[Recording Hook] Failed to get initial state:", err);
      }
    });

  // Listen to backend events concurrently with a disposed guard so unmounting
  // mid-registration (including React.StrictMode) immediately cleans up.
  const listenerPromises = [
    listen<{ state: RecordingState; error?: string | null }>(
      "recording-state-changed",
      (event) => {
        if (disposed) return;
        sawEvent = true;
        log.debug("[Recording Hook] State changed:", event.payload);
        setSnapshot({ state: event.payload.state, error: event.payload.error || null });
      },
    ),
    listen("recording-started", () => {
      if (disposed) return;
      sawEvent = true;
      log.info("[Recording Hook] Recording started");
      setSnapshot({ state: "recording", error: null });
    }),
    listen("recording-timeout", () => {
      if (disposed) return;
      sawEvent = true;
      log.debug("[Recording Hook] Recording timeout");
      setSnapshot({ state: "stopping", error: snapshot.error });
    }),
    listen("recording-stopped-silence", () => {
      if (disposed) return;
      log.debug("[Recording Hook] Recording stopped due to silence");
    }),
    listen("transcription-started", () => {
      if (disposed) return;
      sawEvent = true;
      log.debug("[Recording Hook] Transcription started");
      setSnapshot({ state: "transcribing", error: snapshot.error });
    }),
  ];

  void Promise.allSettled(listenerPromises).then((results) => {
    const resolved: Array<() => void> = [];
    for (const result of results) {
      if (result.status === "fulfilled") {
        resolved.push(result.value);
      } else if (!disposed) {
        log.error("[Recording Hook] Failed to register listener:", result.reason);
      }
    }
    if (disposed) {
      resolved.forEach((unsub) => unsub());
    } else {
      unsubscribers = resolved;
    }
  });

  return () => {
    disposed = true;
    unsubscribers.forEach((unsub) => unsub());
    unsubscribers = [];
  };
}

export function useRecording(options?: UseRecordingOptions): UseRecordingReturn {
  const subscribe = options?.subscribe ?? true;

  useEffect(() => retainRecordingListeners(), []);

  const current = useSyncExternalStore(
    subscribe ? subscribeRecordingStore : noopSubscribe,
    subscribe ? getRecordingSnapshot : getStaticSnapshot,
    getStaticSnapshot,
  );

  // Simple command invocations - let backend handle all state management
  const startRecording = useCallback(async (): Promise<boolean> => {
    try {
      log.debug("[Recording Hook] Invoking start_recording...");
      const started = await invoke<boolean>("start_recording");
      return started === true;
    } catch (err) {
      log.error("[Recording Hook] Failed to start recording:", err);
      setSnapshot({
        state: "error",
        error: `${getCommandErrorMessage(err, "Recording could not start")}. Try again in a moment.`,
      });
      return false;
    }
  }, []);

  const stopRecording = useCallback(async () => {
    try {
      log.debug("[Recording Hook] Invoking stop_recording...");
      await invoke("stop_recording");
    } catch (err) {
      log.error("[Recording Hook] Failed to stop recording:", err);
      setSnapshot({
        state: "error",
        error: `${getCommandErrorMessage(err, "Recording could not stop")}. Try again in a moment.`,
      });
    }
  }, []);

  const toggleRecording = useCallback(async (): Promise<ToggleRoute | null> => {
    try {
      log.debug("[Recording Hook] Invoking toggle_recording...");
      return await invoke<ToggleRoute>("toggle_recording", { source: "hotkey" });
    } catch (err) {
      log.error("[Recording Hook] Failed to toggle recording:", err);
      setSnapshot({
        state: "error",
        error: `${getCommandErrorMessage(err, "Recording could not start or stop")}. Try again in a moment.`,
      });
      return null;
    }
  }, []);

  // When subscribe is false, expose live getters backed by the module store so
  // event handlers read fresh state without re-rendering the owner component.
  const nonSubscribedHandle = useMemo<UseRecordingReturn>(
    () => ({
      get state() {
        return getRecordingSnapshot().state;
      },
      get error() {
        return getRecordingSnapshot().error;
      },
      get isActive() {
        const s = getRecordingSnapshot().state;
        return s !== "idle" && s !== "error";
      },
      startRecording,
      stopRecording,
      toggleRecording,
    }),
    [startRecording, stopRecording, toggleRecording],
  );

  if (!subscribe) {
    return nonSubscribedHandle;
  }

  return {
    state: current.state,
    error: current.error,
    startRecording,
    stopRecording,
    toggleRecording,
    isActive: current.state !== "idle" && current.state !== "error",
  };
}
