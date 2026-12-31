import { useState, useEffect, useCallback, useMemo, useRef } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { useSettings } from "@/contexts/SettingsContext";
import type { ModelStatusResponse } from "@/lib/model-status";
import { createLogger } from "@/lib/logger";
import { fetchModelStatus } from "@/lib/model-status";

const log = createLogger("model-availability");
export type RemoteAvailabilityStatus =
  | "unknown"
  | "online"
  | "offline"
  | "identity_changed"
  | "auth_failed"
  | "self_connection";

type RemoteAvailabilityStatusPayload =
  | RemoteAvailabilityStatus
  | "Unknown"
  | "Online"
  | "Offline"
  | "IdentityChanged"
  | "AuthFailed"
  | "SelfConnection";

interface RecognitionAvailabilitySnapshot {
  tinyasr_available?: boolean;
  whisper_available: boolean;
  parakeet_available: boolean;
  cloud_selected: boolean;
  cloud_ready: boolean;
  remote_selected: boolean;
  remote_status?: RemoteAvailabilityStatusPayload;
  remote_available: boolean;
  remote_last_checked?: number | string | null;
}

interface ModelAvailabilityState {
  hasModels: boolean | null;
  selectedModelAvailable: boolean | null;
  remoteSelected: boolean;
  remoteAvailable: boolean;
  remoteStatus: RemoteAvailabilityStatus;
  remoteLastChecked: number | string | null;
  isChecking: boolean;
}

/** Snapshot of model availability — the subset without isChecking/checkModels. */
export interface ModelAvailabilitySnapshot {
  hasModels: boolean | null;
  selectedModelAvailable: boolean | null;
  remoteSelected: boolean;
  remoteAvailable: boolean;
  remoteStatus: RemoteAvailabilityStatus;
  remoteLastChecked: number | string | null;
}

/** Full return type of useModelAvailability. Import this type at consumers. */
export interface ModelAvailability extends ModelAvailabilitySnapshot {
  isChecking: boolean;
  checkModels: () => Promise<ModelAvailabilitySnapshot>;
}

type DerivedAvailabilityState = ModelAvailabilitySnapshot;

const FALLBACK_AVAILABILITY: RecognitionAvailabilitySnapshot = {
  whisper_available: false,
  parakeet_available: false,
  cloud_selected: false,
  cloud_ready: false,
  remote_selected: false,
  remote_status: "unknown",
  remote_available: false,
  remote_last_checked: null,
};

const DEFAULT_STATE: ModelAvailabilityState = {
  hasModels: null,
  selectedModelAvailable: null,
  remoteSelected: false,
  remoteAvailable: false,
  remoteStatus: "unknown",
  remoteLastChecked: null,
  isChecking: false,
};

function getLocalSelectedModelAvailability(
  status: ModelStatusResponse,
  selectedModel?: string | null,
) {
  if (!selectedModel) {
    return false;
  }

  const match = status.models.find((model) => model.name === selectedModel);
  return !!match && match.downloaded && !match.requires_setup;
}

function normalizeRemoteStatus(
  snapshot: RecognitionAvailabilitySnapshot,
): RemoteAvailabilityStatus {
  switch (snapshot.remote_status) {
    case "online":
    case "Online":
      return "online";
    case "offline":
    case "Offline":
      return "offline";
    case "identity_changed":
    case "IdentityChanged":
      return "identity_changed";
    case "auth_failed":
    case "AuthFailed":
      return "auth_failed";
    case "self_connection":
    case "SelfConnection":
      return "self_connection";
    case "unknown":
    case "Unknown":
      return "unknown";
    default:
      if (!snapshot.remote_selected) {
        return "unknown";
      }

      return snapshot.remote_available ? "online" : "unknown";
  }
}

function deriveAvailabilityState(
  snapshot: RecognitionAvailabilitySnapshot,
  fallbackSelectedModelAvailable: boolean | null,
): DerivedAvailabilityState {
  const remoteSelected = snapshot.remote_selected;
  const remoteStatus = normalizeRemoteStatus(snapshot);
  const remoteAvailable = remoteStatus === "online";
  const hasLocalReadySource =
    snapshot.tinyasr_available ||
    snapshot.whisper_available ||
    snapshot.parakeet_available ||
    (snapshot.cloud_selected && snapshot.cloud_ready);

  const hasModels =
    remoteSelected && remoteStatus === "unknown"
      ? hasLocalReadySource
        ? true
        : null
      : hasLocalReadySource || remoteAvailable;

  const selectedModelAvailable = remoteSelected
    ? remoteStatus === "unknown"
      ? null
      : remoteAvailable
    : fallbackSelectedModelAvailable;

  return {
    hasModels,
    selectedModelAvailable,
    remoteSelected,
    remoteAvailable,
    remoteStatus,
    remoteLastChecked: snapshot.remote_last_checked ?? null,
  };
}

export function useModelAvailability() {
  const { settings, isLoading: settingsLoading } = useSettings();
  const selectedModel = settings?.current_model;
  const [state, setState] = useState<ModelAvailabilityState>(DEFAULT_STATE);
  const refreshGenerationRef = useRef(0);
  // Read through refs so checkModels (and the event listeners that call it) keep
  // a stable identity when the selected model changes.
  const selectedModelRef = useRef(selectedModel);
  useEffect(() => {
    selectedModelRef.current = selectedModel;
  }, [selectedModel]);
  const latestAvailabilityRef = useRef<DerivedAvailabilityState>({
    hasModels: DEFAULT_STATE.hasModels,
    selectedModelAvailable: DEFAULT_STATE.selectedModelAvailable,
    remoteSelected: DEFAULT_STATE.remoteSelected,
    remoteAvailable: DEFAULT_STATE.remoteAvailable,
    remoteStatus: DEFAULT_STATE.remoteStatus,
    remoteLastChecked: DEFAULT_STATE.remoteLastChecked,
  });
  const remoteStateRef = useRef({
    remoteSelected: DEFAULT_STATE.remoteSelected,
    remoteStatus: DEFAULT_STATE.remoteStatus,
    remoteLastChecked: DEFAULT_STATE.remoteLastChecked,
  });

  useEffect(() => {
    remoteStateRef.current = {
      remoteSelected: state.remoteSelected,
      remoteStatus: state.remoteStatus,
      remoteLastChecked: state.remoteLastChecked,
    };
  }, [state.remoteSelected, state.remoteStatus, state.remoteLastChecked]);

  const applyCanonicalAvailability = useCallback(
    (snapshot: RecognitionAvailabilitySnapshot, fallbackSelectedModelAvailable: boolean | null) => {
      const derived = deriveAvailabilityState(snapshot, fallbackSelectedModelAvailable);
      latestAvailabilityRef.current = derived;
      remoteStateRef.current = {
        remoteSelected: derived.remoteSelected,
        remoteStatus: derived.remoteStatus,
        remoteLastChecked: derived.remoteLastChecked,
      };
      setState((current) => ({
        ...current,
        ...derived,
        isChecking: false,
      }));
      return derived;
    },
    [],
  );

  const checkModels = useCallback(async () => {
    const refreshGeneration = ++refreshGenerationRef.current;
    setState((current) => ({ ...current, isChecking: true }));

    try {
      const [status, availabilityResult] = await Promise.all([
        fetchModelStatus(),
        invoke<RecognitionAvailabilitySnapshot | null>("get_recognition_availability_snapshot"),
      ]);

      if (refreshGeneration !== refreshGenerationRef.current) {
        return latestAvailabilityRef.current;
      }

      const availability = availabilityResult ?? FALLBACK_AVAILABILITY;
      const localSelectedModelAvailable = getLocalSelectedModelAvailability(
        status,
        selectedModelRef.current,
      );
      return applyCanonicalAvailability(availability, localSelectedModelAvailable);
    } catch (error) {
      log.error("Failed to check model availability:", error);
      if (refreshGeneration !== refreshGenerationRef.current) {
        return latestAvailabilityRef.current;
      }

      const unresolved: DerivedAvailabilityState = {
        hasModels: null,
        selectedModelAvailable: null,
        remoteSelected: remoteStateRef.current.remoteSelected,
        remoteAvailable: false,
        remoteStatus: "unknown",
        remoteLastChecked: remoteStateRef.current.remoteLastChecked,
      };
      latestAvailabilityRef.current = unresolved;
      remoteStateRef.current = {
        remoteSelected: unresolved.remoteSelected,
        remoteStatus: unresolved.remoteStatus,
        remoteLastChecked: unresolved.remoteLastChecked,
      };
      setState((current) => ({
        ...current,
        ...unresolved,
        isChecking: false,
      }));
      return unresolved;
    }
  }, [applyCanonicalAvailability]);

  const waitingForSettings = settings === null && settingsLoading !== false;
  useEffect(() => {
    if (waitingForSettings) return;
    const timeoutId = window.setTimeout(() => {
      void checkModels();
    }, 0);

    return () => window.clearTimeout(timeoutId);
  }, [checkModels, selectedModel, waitingForSettings]);

  useEffect(() => {
    let disposed = false;
    let lastFocusRefreshAt = -Infinity;
    let unlistenTauri: (() => void) | undefined;

    const handleFocus = () => {
      if (disposed) return;
      const { remoteSelected, remoteStatus } = remoteStateRef.current;
      if (!remoteSelected || remoteStatus === "online") return;
      const now = performance.now();
      if (now - lastFocusRefreshAt < 250) return;
      lastFocusRefreshAt = now;
      void invoke("refresh_active_remote_server_status");
    };

    window.addEventListener("focus", handleFocus);
    void listen("tauri://focus", handleFocus).then((unlisten) => {
      if (disposed) unlisten();
      else unlistenTauri = unlisten;
    });

    return () => {
      disposed = true;
      window.removeEventListener("focus", handleFocus);
      unlistenTauri?.();
    };
  }, []);

  useEffect(() => {
    let disposed = false;
    let unsubs: Array<() => void> = [];

    void Promise.allSettled([
      listen("model-downloaded", () => {
        if (!disposed) void checkModels();
      }),
      listen("model-deleted", () => {
        if (!disposed) void checkModels();
      }),
      listen("model-changed", () => {
        if (!disposed) void checkModels();
      }),
      listen("stt-key-saved", () => {
        if (!disposed) void checkModels();
      }),
      listen("stt-key-removed", () => {
        if (!disposed) void checkModels();
      }),
      listen("sharing-status-changed", () => {
        if (!disposed) void checkModels();
      }),
      listen("recognition-availability", (event) => {
        if (disposed) return;
        refreshGenerationRef.current += 1;
        applyCanonicalAvailability(
          event.payload as RecognitionAvailabilitySnapshot,
          latestAvailabilityRef.current.selectedModelAvailable,
        );
      }),
    ]).then((results) => {
      const resolved = results.flatMap((result) =>
        result.status === "fulfilled" ? [result.value] : [],
      );
      if (disposed) {
        resolved.forEach((unsub) => unsub());
      } else {
        unsubs = resolved;
      }
    });

    return () => {
      disposed = true;
      unsubs.forEach((unsub) => unsub());
      unsubs = [];
    };
  }, [applyCanonicalAvailability, checkModels]);

  return useMemo(
    () => ({
      hasModels: state.hasModels,
      selectedModelAvailable: state.selectedModelAvailable,
      remoteSelected: state.remoteSelected,
      remoteAvailable: state.remoteAvailable,
      remoteStatus: state.remoteStatus,
      remoteLastChecked: state.remoteLastChecked,
      isChecking: state.isChecking,
      checkModels,
    }),
    [state, checkModels],
  );
}
