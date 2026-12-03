import type { BareModifierSpec } from "@/components/HotkeyInput";
import {
  DEFAULT_HOTKEY,
  isRemoteServerOnline,
  type HotkeyCheck,
  type DiscoveredRemoteServer,
  type OnboardingDesktopProps,
  type PermissionState,
  type SourceType,
  type Step,
} from "@/components/onboarding/onboardingTypes";
import type { SavedConnection } from "@/components/RemoteServerCard";
import { useSettings } from "@/contexts/SettingsContext";
import { useAccessibilityPermission } from "@/hooks/useAccessibilityPermission";
import { useMicrophonePermission } from "@/hooks/useMicrophonePermission";
import { getCloudProviderByModel, isCloudEngine } from "@/lib/cloudProviders";
import { createLogger } from "@/lib/logger";
import { isMacOS, isWindows } from "@/lib/platform";
import { findActivePrimaryBinding } from "@/lib/shortcut-display";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { toast } from "sonner";
import type {
  ModifierKind,
  ModifierSide,
  ShortcutBinding,
  ShortcutSettings,
} from "@/types/shortcuts";
import { isCloudModel, isLocalModel, type ModelInfo } from "@/types";

const log = createLogger("onboarding");

/** How long the hotkey check waits for a press before saying it heard nothing. */
export const HOTKEY_CHECK_QUIET_MS = 8_000;

// Backend errors come back from invoke() as plain strings that may carry key
// names or file details, so only a coarse kind is logged and shown.
function describeSaveError(error: unknown): { kind: string; message: string } {
  const raw = error instanceof Error ? error.message : typeof error === "string" ? error : "";
  if (
    /^Invalid (key combination|shortcut format|hotkey)|modifier-only|Escape is reserved/.test(raw)
  ) {
    return { kind: "invalid_key", message: "Voicetypr can't use that key as a hotkey." };
  }
  if (/duplicates|are the same|Duplicate enabled/.test(raw)) {
    return {
      kind: "conflict",
      message: "That hotkey is already used by another Voicetypr shortcut.",
    };
  }
  if (/settings store|save settings/i.test(raw)) {
    return { kind: "settings_save", message: "Voicetypr couldn't save your settings." };
  }
  return { kind: "unknown", message: "Voicetypr couldn't save your hotkey." };
}

export function useOnboardingDesktop({
  onCompletionStart,
  onCompletionError,
  onComplete,
  onOpenAnyway,
  modelManagement,
}: OnboardingDesktopProps) {
  const { settings, updateSettings } = useSettings();
  const {
    hasPermission: hasMicPermission,
    checkPermission: checkMicPermission,
    requestPermission: requestMicPermission,
  } = useMicrophonePermission({ checkOnMount: false });
  const {
    hasPermission: hasAccessPermission,
    checkPermission: checkAccessPermission,
    requestPermission: requestAccessPermission,
  } = useAccessibilityPermission({ checkOnMount: false });

  const checkPermissions = useCallback(async () => {
    await Promise.all([checkMicPermission(), checkAccessPermission()]);
  }, [checkMicPermission, checkAccessPermission]);
  const checkPermissionsRef = useRef(checkPermissions);
  useEffect(() => {
    checkPermissionsRef.current = checkPermissions;
  });
  const {
    models,
    loadModels,
    modelOrder,
    downloadProgress,
    verifyingModels,
    downloadErrors = {},
    downloadModel,
    cancelDownload,
    deleteModel,
    repairModel,
    isLoading,
  } = modelManagement;

  const [currentStep, setCurrentStep] = useState<Step>("welcome");
  // Both independent privacy choices are opt-out and default to checked.
  const [telemetryOptIn, setTelemetryOptIn] = useState(true);
  const [analyticsOptIn, setAnalyticsOptIn] = useState(true);
  const [sourceType, setSourceType] = useState<SourceType>(() =>
    isCloudEngine(settings?.current_model_engine ?? "") ? "cloud" : "local",
  );
  const [hotkey, setHotkey] = useState(() => settings?.hotkey || "");
  const [isEditingHotkey, setIsEditingHotkey] = useState(false);
  const [capturedBareModifier, setCapturedBareModifier] = useState<BareModifierSpec | null>(null);
  const [isRequestingPermission, setIsRequestingPermission] = useState<string | null>(null);
  const [checkingPermissions, setCheckingPermissions] = useState<Set<string>>(new Set());
  const [remoteServers, setRemoteServers] = useState<SavedConnection[]>([]);
  const [activeRemoteServerId, setActiveRemoteServerId] = useState<string | null>(null);
  const [isLoadingRemoteServers, setIsLoadingRemoteServers] = useState(false);
  const [showAddRemoteModal, setShowAddRemoteModal] = useState(false);
  const [discoveredRemoteServers, setDiscoveredRemoteServers] = useState<DiscoveredRemoteServer[]>(
    [],
  );
  const [selectedDiscoveredServer, setSelectedDiscoveredServer] =
    useState<DiscoveredRemoteServer | null>(null);
  const [isSavingCompletion, setIsSavingCompletion] = useState(false);
  const [holdToTalk, setHoldToTalk] = useState(false);
  const [stepError, setStepError] = useState<string | null>(null);
  const [isReportOpen, setIsReportOpen] = useState(false);
  const [canOpenAnyway, setCanOpenAnyway] = useState(false);
  const [isSavingHotkey, setIsSavingHotkey] = useState(false);
  const [isLeavingSetup, setIsLeavingSetup] = useState(false);
  // After a save the step asks for one real press of the shortcut.
  const [hotkeyCheck, setHotkeyCheck] = useState<HotkeyCheck>("off");
  // Bumped on every edit of the choice, so a save that finishes after a newer
  // edit does not start a check for the older choice.
  const hotkeyDraft = useRef(0);
  const hotkeySaveInFlight = useRef(false);
  const [cloudModelSetup, setCloudModelSetup] = useState<string | null>(null);
  const [isSavingCloudKey, setIsSavingCloudKey] = useState(false);
  const [hotkeyHydrated, setHotkeyHydrated] = useState(() => Boolean(settings?.hotkey));
  const [previousSettings, setPreviousSettings] = useState(settings);
  const sourceChosenByUser = useRef(false);
  // A privacy box is written only when its stored value was read or the user set
  // it, so an unread opt-out is never overwritten with the default-on state.
  const consentLoaded = useRef(false);
  const consentTouched = useRef({ telemetry: false, analytics: false });

  // Hydrate persisted consent so a relaunched onboarding cannot silently
  // overwrite a previously stored opt-out with the default-on state. A box the
  // user already changed keeps the user's choice.
  useEffect(() => {
    let cancelled = false;
    Promise.all([
      invoke<{ enabled: boolean }>("get_telemetry_status"),
      invoke<{ enabled: boolean }>("get_product_analytics_status"),
    ])
      .then(([telemetry, analytics]) => {
        if (cancelled) return;
        if (!consentTouched.current.telemetry) setTelemetryOptIn(telemetry.enabled);
        if (!consentTouched.current.analytics) setAnalyticsOptIn(analytics.enabled);
        consentLoaded.current = true;
      })
      .catch((error) => {
        log.error(`Failed to read stored privacy choices (${describeSaveError(error).kind})`);
      });
    return () => {
      cancelled = true;
    };
  }, []);

  // Mirror a hotkey that arrives with settings during render rather than
  // synchronously updating state from the settings effect below.
  if (settings !== previousSettings) {
    setPreviousSettings(settings);
    if (settings?.hotkey && !hotkeyHydrated) {
      setHotkey(settings.hotkey);
      setCapturedBareModifier(null);
      setHotkeyHydrated(true);
    }
  }

  const permissions = {
    microphone: {
      status: hasMicPermission === null ? "checking" : hasMicPermission ? "granted" : "denied",
    } as PermissionState,
    accessibility: {
      status:
        hasAccessPermission === null ? "checking" : hasAccessPermission ? "granted" : "denied",
    } as PermissionState,
  };

  const steps = useMemo(
    () =>
      isMacOS
        ? (["welcome", "source", "permissions", "readiness", "hotkey", "success"] satisfies Step[])
        : (["welcome", "source", "readiness", "hotkey", "success"] satisfies Step[]),
    [],
  );

  const currentIndex = steps.indexOf(currentStep);
  const selectedModelName = settings?.current_model || null;
  const selectedModel = selectedModelName ? models[selectedModelName] : null;
  const localModelNames = useMemo(
    () => modelOrder.filter((name) => models[name] && isLocalModel(models[name])),
    [modelOrder, models],
  );
  const cloudModelNames = useMemo(
    () => modelOrder.filter((name) => models[name] && isCloudModel(models[name])),
    [modelOrder, models],
  );
  const activeCloudProvider = cloudModelSetup
    ? getCloudProviderByModel(cloudModelSetup)
    : undefined;
  const activeRemoteServer = useMemo(
    () => remoteServers.find((server) => server.id === activeRemoteServerId) ?? null,
    [activeRemoteServerId, remoteServers],
  );
  const isModelReady = useCallback(
    (name: string) => models[name]?.downloaded === true && !models[name]?.requires_setup,
    [models],
  );
  const handleDeleteModel = useCallback(
    async (modelName: string) => {
      const deleted = await deleteModel(modelName);
      if (deleted && settings?.current_model === modelName) {
        await updateSettings({ current_model: "", current_model_engine: "whisper" });
      }
    },
    [deleteModel, settings, updateSettings],
  );
  const localReady = Boolean(
    sourceType === "local" &&
    selectedModelName &&
    selectedModel &&
    isLocalModel(selectedModel) &&
    isModelReady(selectedModelName),
  );
  const cloudReady = Boolean(
    sourceType === "cloud" &&
    selectedModelName &&
    selectedModel &&
    isCloudModel(selectedModel) &&
    isModelReady(selectedModelName),
  );
  const hasDownloadedLocalModel = localModelNames.some((name) => isModelReady(name));
  const remoteReady = sourceType === "remote" && isRemoteServerOnline(activeRemoteServer);
  const sourceReady =
    sourceType === "local" ? localReady : sourceType === "cloud" ? cloudReady : remoteReady;

  const loadRemoteServers = useCallback(async () => {
    setIsLoadingRemoteServers(true);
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

      const allServers = savedServers;

      setActiveRemoteServerId(activeServer);
      setRemoteServers(allServers);
      setDiscoveredRemoteServers(discoveredCandidates);

      const refreshedServers = await Promise.all(
        allServers.map(async (server) => {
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
    if (currentStep !== "permissions") return;
    void checkPermissions();
  }, [currentStep, checkPermissions]);

  useEffect(() => {
    if (currentStep !== "permissions") return;
    const handleFocus = () => {
      void checkPermissionsRef.current();
    };

    window.addEventListener("focus", handleFocus);
    return () => window.removeEventListener("focus", handleFocus);
  }, [currentStep]);

  useEffect(() => {
    if (currentStep !== "readiness" || sourceType !== "remote") return;
    void (async () => {
      await Promise.resolve();
      await loadRemoteServers();
    })();
  }, [currentStep, sourceType, loadRemoteServers]);

  useEffect(() => {
    let cancelled = false;
    void invoke<string | null>("get_active_remote_server")
      .then((serverId) => {
        if (!cancelled && serverId) {
          setActiveRemoteServerId(serverId);
          if (!sourceChosenByUser.current) {
            setSourceType("remote");
          }
        }
      })
      .catch((error) => {
        log.error("[OnboardingDesktop] Failed to restore active remote server:", error);
      });
    return () => {
      cancelled = true;
    };
  }, []);

  useEffect(() => {
    if (!settings || hotkeyHydrated) return;
    let cancelled = false;
    const draft = hotkeyDraft.current;
    void invoke<ShortcutSettings>("get_shortcut_settings")
      .then((shortcutSettings) => {
        if (cancelled) return;
        // A choice the user made while this read ran wins over the stored one.
        if (draft !== hotkeyDraft.current) {
          setHotkeyHydrated(true);
          return;
        }
        const primary = findActivePrimaryBinding(shortcutSettings.bindings);
        if (primary?.modifier && isWindows) {
          // Setup does not offer a lone modifier on Windows; start from the default
          // in the same mode.
          setHotkey(DEFAULT_HOTKEY);
          setHoldToTalk(primary.action === "hold_to_record");
        } else if (primary?.modifier) {
          setCapturedBareModifier(primary.modifier);
          setHotkey("");
          setHoldToTalk(primary.action === "hold_to_record");
        } else {
          setHotkey("Alt+Space");
        }
        setHotkeyHydrated(true);
      })
      .catch((error) => {
        if (cancelled) return;
        log.error(
          `[OnboardingDesktop] Failed to restore configured hotkey (${describeSaveError(error).kind})`,
        );
        if (draft === hotkeyDraft.current) setHotkey("Alt+Space");
        setHotkeyHydrated(true);
      });
    return () => {
      cancelled = true;
    };
  }, [settings, hotkeyHydrated]);

  const confirmSource = (nextSourceType: SourceType) => {
    sourceChosenByUser.current = true;
    setSourceType(nextSourceType);
  };

  const checkSinglePermission = async (type: "microphone" | "accessibility") => {
    setCheckingPermissions((prev) => new Set(prev).add(type));

    try {
      if (type === "microphone") {
        await checkMicPermission();
      } else {
        await checkAccessPermission();
      }
    } catch (error) {
      log.error(`Failed to check ${type} permission:`, error);
    } finally {
      setCheckingPermissions((prev) => {
        const next = new Set(prev);
        next.delete(type);
        return next;
      });
    }
  };

  const requestPermission = async (type: "microphone" | "accessibility") => {
    setIsRequestingPermission(type);
    try {
      if (type === "microphone") {
        const granted = await requestMicPermission();
        if (!granted) {
          await invoke("open_microphone_settings");
        }
      } else {
        const granted = await requestAccessPermission();
        if (!granted) {
          await invoke("open_accessibility_settings");
        }
      }
    } catch (error) {
      log.error(`Failed to request ${type} permission:`, error);
    } finally {
      setIsRequestingPermission(null);
    }
  };

  const selectModel = async (modelName: string, source: "local" | "cloud") => {
    const info: ModelInfo | undefined = models[modelName];
    if (!info) {
      toast.error("That model is not available");
      return;
    }
    sourceChosenByUser.current = true;
    await invoke("set_active_remote_server", { serverId: null });
    setActiveRemoteServerId(null);
    setSourceType(source);
    await updateSettings({
      current_model: modelName,
      current_model_engine: info.engine ?? "whisper",
    });
  };

  const selectLocalModel = (modelName: string) => selectModel(modelName, "local");

  const selectCloudModel = (modelName: string) => selectModel(modelName, "cloud");

  const handleCloudKeySubmit = async (apiKey: string) => {
    if (!activeCloudProvider) return;
    setIsSavingCloudKey(true);
    try {
      await activeCloudProvider.addKey(apiKey);
      await loadModels();
      await selectCloudModel(activeCloudProvider.modelName);
      setCloudModelSetup(null);
      toast.success(`${activeCloudProvider.providerName} connected`);
    } catch (error) {
      const message = error instanceof Error ? error.message : String(error);
      toast.error(`Failed to connect ${activeCloudProvider.providerName}: ${message}`);
    } finally {
      setIsSavingCloudKey(false);
    }
  };

  const switchToLocalReadiness = () => {
    confirmSource("local");
  };

  const selectRemoteServer = async (serverId: string) => {
    const server = remoteServers.find((candidate) => candidate.id === serverId);
    if (!isRemoteServerOnline(server)) {
      toast.error("Remote Voicetypr is not online yet");
      return;
    }

    await invoke("set_active_remote_server", { serverId });
    setActiveRemoteServerId(serverId);
    confirmSource("remote");
    toast.success("Remote Voicetypr selected");
  };

  const handleRemoteServerAdded = (server: SavedConnection) => {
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
    setActiveRemoteServerId(server.id);
    void invoke("set_active_remote_server", { serverId: server.id }).catch((error) => {
      log.error("[OnboardingDesktop] Failed to activate remote server:", error);
      toast.error("Remote Voicetypr was added, but could not be selected");
    });
    confirmSource("remote");
    void loadRemoteServers();
  };

  const handleAddDiscoveredRemoteServer = async (server: DiscoveredRemoteServer) => {
    if (server.auth_required) {
      setSelectedDiscoveredServer(server);
      setShowAddRemoteModal(true);
      return;
    }

    try {
      const added = await invoke<SavedConnection>("add_remote_server", {
        host: server.host,
        port: server.port,
        password: null,
        name: server.name,
      });
      handleRemoteServerAdded(added);
      toast.success(`${server.name} selected`);
    } catch (error) {
      log.error("[OnboardingDesktop] Failed to add discovered remote server:", error);
      toast.error(error instanceof Error ? error.message : "Failed to add remote Voicetypr");
    }
  };

  // Stable id for the onboarding-created HoldToRecord modifier_hold binding.
  // Using a fixed id means repeated saves replace the same entry instead of
  // accumulating stale bindings.
  const ONBOARDING_HOLD_ID = "onboarding-primary-hold";

  const disableOnboardingHold = async () => {
    const current = await invoke<ShortcutSettings>("get_shortcut_settings");
    const bindings = current?.bindings ?? [];
    if (!bindings.some((b) => b.id === ONBOARDING_HOLD_ID && b.enabled)) return;
    await invoke("update_shortcut_settings", {
      settings: {
        bindings: bindings.map((b) => (b.id === ONBOARDING_HOLD_ID ? { ...b, enabled: false } : b)),
      },
    });
  };

  // Leaving setup early saves only the hotkey; the rest is setup's to save.
  const saveHotkeySettings = async ({ hotkeyOnly = false }: { hotkeyOnly?: boolean } = {}) => {
    const setupFields = hotkeyOnly
      ? {}
      : {
          current_model: selectedModelName || "",
          current_model_engine: selectedModel?.engine ?? "whisper",
          speech_language: "en",
          onboarding_completed: false,
        };
    if (capturedBareModifier) {
      // ── Bare modifier path ────────────────────────────────────────────
      // 1. Unregister (and clear) any existing primary global shortcut.
      //    set_global_shortcut("") is the backend's "clear primary" contract.
      await invoke("set_global_shortcut", { shortcut: "" });

      // 2. Upsert the native binding with the stable id, action determined by Hold to talk.
      //    holdToTalk ON  → modifier_hold / hold_to_record (PTT).
      //    holdToTalk OFF → isolated_tap / toggle_recording (single tap to toggle).
      const currentSettings = await invoke<ShortcutSettings>("get_shortcut_settings");
      const newBinding: ShortcutBinding = holdToTalk
        ? {
            id: ONBOARDING_HOLD_ID,
            action: "hold_to_record",
            shortcut: "",
            trigger: "hold",
            enabled: true,
            allow_risky_combo: false,
            trigger_kind: "modifier_hold",
            modifier: {
              modifier: capturedBareModifier.modifier as ModifierKind,
              side: capturedBareModifier.side as ModifierSide,
            },
          }
        : {
            id: ONBOARDING_HOLD_ID,
            action: "toggle_recording",
            shortcut: "",
            trigger: "pressed",
            enabled: true,
            allow_risky_combo: false,
            trigger_kind: "isolated_tap",
            modifier: {
              modifier: capturedBareModifier.modifier as ModifierKind,
              side: capturedBareModifier.side as ModifierSide,
            },
          };
      await invoke("update_shortcut_settings", {
        settings: {
          bindings: [
            ...(currentSettings?.bindings ?? []).filter((b) => b.id !== ONBOARDING_HOLD_ID),
            newBinding,
          ],
        },
      });

      // 3. Persist the remaining settings.
      await updateSettings({
        hotkey: "",
        recording_mode: holdToTalk ? "push_to_talk" : "toggle",
        ...setupFields,
      });
    } else {
      // ── Combo / safe single-key path ──────────────────────────────────
      // 1. Register the new primary shortcut (also saves hotkey to store).
      await invoke("set_global_shortcut", { shortcut: hotkey });

      // 2. Disable any onboarding-created bare-modifier binding so there is
      //    never BOTH a primary global shortcut and a modifier_hold binding.
      //    The row stays: the trigger engine reads a disabled primary as a
      //    finished migration, and deleting it would make it pick another
      //    lone-modifier shortcut the user added.
      await disableOnboardingHold();

      // 3. Persist the remaining settings.
      await updateSettings({
        hotkey,
        recording_mode: holdToTalk ? "push_to_talk" : "toggle",
        ...setupFields,
      });
    }
  };

  const handleGpuToggle = async (checked: boolean) => {
    await updateSettings({ transcription_acceleration: checked ? "auto" : "cpu" });
  };

  // Which boxes may be written is decided once, before any write, so stored
  // choices that finish loading mid-save are never overwritten by the defaults.
  const saveConsent = async () => {
    const writeTelemetry = consentLoaded.current || consentTouched.current.telemetry;
    const writeAnalytics = consentLoaded.current || consentTouched.current.analytics;
    if (writeTelemetry) await invoke("set_telemetry_consent", { enabled: telemetryOptIn });
    if (writeAnalytics) {
      await invoke("set_product_analytics_consent", { enabled: analyticsOptIn });
    }
  };

  const completeOnboarding = async (): Promise<boolean> => {
    setIsSavingCompletion(true);
    onCompletionStart?.();
    let privacySaved = false;
    try {
      // Persist privacy choices before publishing onboarding completion. The
      // settings context updates optimistically, so setting onboarding_completed
      // first would mount the main app's consent dialog while these writes were
      // still pending. That dialog would then retain the old default-on state.
      await saveConsent();
      privacySaved = true;

      await updateSettings({ onboarding_completed: true }, { publishAfterSave: true });

      try {
        await invoke("record_onboarding_completed");
      } catch (analyticsError) {
        // Capturing the acknowledgement event is best-effort. The consent
        // choices themselves have already been persisted successfully.
        log.error("Failed to record onboarding completion:", analyticsError);
      }
      onComplete();
      return true;
    } catch (error) {
      onCompletionError?.();
      log.error(`Failed to complete onboarding (${describeSaveError(error).kind})`);
      // Leaving setup is offered only once the privacy choices are saved, so an
      // opt-out is never lost on the way into the app.
      setCanOpenAnyway(privacySaved);
      setStepError(
        privacySaved
          ? "Voicetypr couldn't save that setup is finished."
          : "Voicetypr couldn't save your privacy choices.",
      );
      return false;
    } finally {
      setIsSavingCompletion(false);
    }
  };

  // The check listens on the real trigger path: while armed, the backend reports
  // the recording shortcut as heard instead of recording. It stays armed for the
  // rest of the step so a second press never starts a recording here, and is
  // re-armed before the backend's two-minute expiry.
  // The prompt shows only once the backend has acknowledged the arm; a failed
  // arm or renewal ends the check with a line saying so. Only the binding this
  // step saved can satisfy it. It is also armed while the field captures keys,
  // so pressing a saved shortcut there never starts a recording; a press heard
  // then does not count as the check.
  const checkingHotkey = currentStep === "hotkey" && (hotkeyCheck !== "off" || isEditingHotkey);
  const expectedBindingId = capturedBareModifier ? ONBOARDING_HOLD_ID : "primary";
  useEffect(() => {
    if (!checkingHotkey) return;
    let disposed = false;
    let rearm: number | undefined;
    const disarm = () => {
      window.clearInterval(rearm);
      void invoke("arm_hotkey_check", { armed: false }).catch(() => undefined);
    };
    const fail = (what: string, error: unknown) => {
      log.error(
        `[OnboardingDesktop] ${what} the hotkey check failed (${describeSaveError(error).kind})`,
      );
      disarm();
      if (!disposed) setHotkeyCheck("unavailable");
    };
    const arm = () => invoke("arm_hotkey_check", { armed: true });
    const heard = listen<string>("hotkey-check-heard", ({ payload }) => {
      if (!disposed && payload === expectedBindingId) {
        setHotkeyCheck((current) => (current === "off" ? current : "heard"));
      }
    });
    void heard
      .then(() => (disposed ? undefined : arm()))
      .then(() => {
        if (disposed) return;
        setHotkeyCheck((current) => (current === "arming" ? "waiting" : current));
        rearm = window.setInterval(() => {
          arm().catch((error: unknown) => fail("Renewing", error));
        }, 60_000);
      })
      .catch((error: unknown) => fail("Arming", error));
    return () => {
      disposed = true;
      disarm();
      void heard.then((unlisten) => unlisten()).catch(() => undefined);
    };
  }, [checkingHotkey, expectedBindingId]);

  // A check that hears nothing for a while says so in the same row; a press
  // still turns it into "heard".
  useEffect(() => {
    if (hotkeyCheck !== "waiting") return;
    const timer = setTimeout(() => {
      setHotkeyCheck((current) => (current === "waiting" ? "unheard" : current));
    }, HOTKEY_CHECK_QUIET_MS);
    return () => clearTimeout(timer);
  }, [hotkeyCheck]);

  const handleNext = async () => {
    if (isLeavingSetup) return;
    try {
      if (currentStep === "welcome") {
        setCurrentStep("source");
        return;
      }

      if (currentStep === "source") {
        setCurrentStep(isMacOS ? "permissions" : "readiness");
        return;
      }

      if (currentStep === "permissions") {
        setCurrentStep("readiness");
        return;
      }

      if (currentStep === "readiness") {
        if (sourceType !== "remote") {
          try {
            await invoke("set_active_remote_server", { serverId: null });
          } catch (error) {
            log.error(
              `[OnboardingDesktop] Clearing remote source failed (${describeSaveError(error).kind})`,
            );
            setStepError("Voicetypr couldn't save where dictation runs.");
            return;
          }
          setActiveRemoteServerId(null);
        }
        setStepError(null);
        setCurrentStep("hotkey");
        return;
      }

      if (currentStep === "hotkey") {
        if (hotkeyCheck !== "off") {
          // The check never blocks and never swaps the saved shortcut.
          setHotkeyCheck("off");
          setCurrentStep("success");
          return;
        }
        if (hotkeySaveInFlight.current) return;
        hotkeySaveInFlight.current = true;
        setIsSavingHotkey(true);
        const draft = hotkeyDraft.current;
        try {
          await saveHotkeySettings();
        } catch (error) {
          const { kind, message } = describeSaveError(error);
          log.error(`[OnboardingDesktop] Hotkey save failed (${kind})`);
          setStepError(message);
          return;
        } finally {
          hotkeySaveInFlight.current = false;
          setIsSavingHotkey(false);
        }
        setStepError(null);
        // A choice edited while this save ran is checked after its own save.
        if (draft === hotkeyDraft.current) setHotkeyCheck("arming");
        return;
      }
    } catch (error) {
      log.error("Failed to advance onboarding:", error);
      toast.error(error instanceof Error ? error.message : "Failed to continue onboarding");
    }
  };

  // With no saved hotkey the trigger engine binds this default anyway
  // (engine_host::rebuild_engine_bindings), so skipping saves it explicitly and
  // every screen shows the hotkey that actually works.
  // It is the recovery for a failed save: only the key changes and the chosen
  // Hold to talk mode stays.
  const continueWithDefaultHotkey = async () => {
    if (hotkeySaveInFlight.current || isLeavingSetup) return;
    const keepHold = holdToTalk;
    hotkeySaveInFlight.current = true;
    setIsSavingHotkey(true);
    let saved = "";
    try {
      await invoke("set_global_shortcut", { shortcut: DEFAULT_HOTKEY });
      await disableOnboardingHold();
      await updateSettings({
        hotkey: DEFAULT_HOTKEY,
        recording_mode: keepHold ? "push_to_talk" : "toggle",
        current_model: selectedModelName || "",
        current_model_engine: selectedModel?.engine ?? "whisper",
        speech_language: "en",
        onboarding_completed: false,
      });
      saved = DEFAULT_HOTKEY;
    } catch (error) {
      // Still move on: the success step says the hotkey was not saved and
      // points to Settings, so a broken save never traps the user here.
      log.error(
        `[OnboardingDesktop] Saving the default hotkey failed (${describeSaveError(error).kind})`,
      );
    }
    hotkeySaveInFlight.current = false;
    setIsSavingHotkey(false);
    setHotkey(saved);
    setCapturedBareModifier(null);
    setHoldToTalk(keepHold);
    setHotkeyCheck("off");
    setStepError(null);
    setCurrentStep("success");
  };

  // Saves the privacy choices as they are now before leaving, so a box changed
  // after the failed finish is never lost.
  const openAnyway = async () => {
    setIsSavingCompletion(true);
    try {
      await saveConsent();
    } catch (error) {
      log.error(`Saving privacy choices failed (${describeSaveError(error).kind})`);
      setCanOpenAnyway(false);
      setStepError("Voicetypr couldn't save your privacy choices.");
      return;
    } finally {
      setIsSavingCompletion(false);
    }
    onOpenAnyway();
  };

  // Leaves setup for the app now. Setup is not marked finished, so it shows
  // again at the next launch, as an unfinished setup always has. The app always
  // has a hotkey: with none saved, the default is saved first. It is offered
  // before the last step only, so privacy choices are never saved here; the app
  // asks for them itself.
  const finishLater = async () => {
    if (isLeavingSetup || isSavingCompletion || hotkeySaveInFlight.current) return;
    setIsLeavingSetup(true);
    hotkeySaveInFlight.current = true;
    try {
      // A choice made on the hotkey step but not yet checked is kept, not dropped.
      let keptChoice = false;
      if (
        currentStep === "hotkey" &&
        hotkeyCheck === "off" &&
        hotkeyDraft.current > 0 &&
        (hotkey || capturedBareModifier)
      ) {
        try {
          await saveHotkeySettings({ hotkeyOnly: true });
          keptChoice = true;
        } catch (error) {
          log.error(
            `[OnboardingDesktop] Saving the chosen hotkey before leaving setup failed (${describeSaveError(error).kind})`,
          );
        }
      }
      const shortcuts = await invoke<ShortcutSettings>("get_shortcut_settings");
      if (
        !keptChoice &&
        !settings?.hotkey &&
        !findActivePrimaryBinding(shortcuts?.bindings ?? [])
      ) {
        await invoke("set_global_shortcut", { shortcut: DEFAULT_HOTKEY });
        await updateSettings({ hotkey: DEFAULT_HOTKEY });
      }
    } catch (error) {
      // With nothing saved the trigger engine binds the default, so leaving is still safe.
      log.error(
        `[OnboardingDesktop] Saving a hotkey before leaving setup failed (${describeSaveError(error).kind})`,
      );
    } finally {
      hotkeySaveInFlight.current = false;
      setIsLeavingSetup(false);
    }
    onOpenAnyway();
  };

  const handleBack = () => {
    const previousIndex = currentIndex - 1;
    if (previousIndex >= 0) {
      setHotkeyCheck("off");
      setStepError(null);
      setCurrentStep(steps[previousIndex]);
    }
  };

  const canProceed = () => {
    switch (currentStep) {
      case "source":
        return true;
      case "permissions":
        if (!isMacOS) return true;
        return (
          permissions.microphone.status === "granted" &&
          permissions.accessibility.status === "granted"
        );
      case "readiness":
        return sourceReady;
      case "hotkey":
        return !isEditingHotkey;
      default:
        return true;
    }
  };

  const nextDisabled = !canProceed();

  return {
    currentStep,
    currentIndex,
    steps,
    sourceType,
    confirmSource,
    handleBack,
    handleNext,
    nextDisabled,
    permissions,
    checkingPermissions,
    isRequestingPermission,
    checkSinglePermission,
    requestPermission,
    local: {
      localModelNames,
      models,
      downloadProgress,
      verifyingModels,
      downloadErrors,
      currentModel: settings?.current_model,
      isLoading,
      hasDownloadedLocalModel,
      localReady,
      transcriptionAcceleration: settings?.transcription_acceleration,
      onDownload: (name: string) => {
        void downloadModel(name);
      },
      onSelectLocal: (name: string) => {
        void selectLocalModel(name);
      },
      onCancelDownload: (name: string) => {
        void cancelDownload(name);
      },
      onDelete: handleDeleteModel,
      onRepair: (name: string) => {
        void repairModel(name);
      },
      isModelReady,
      onGpuToggle: (checked: boolean) => {
        void handleGpuToggle(checked);
      },
    },
    cloud: {
      cloudModelNames,
      models,
      currentModel: settings?.current_model,
      isLoading,
      cloudModelSetup,
      isSavingCloudKey,
      isModelReady,
      onSelectCloud: (name: string) => {
        void selectCloudModel(name);
      },
      onSetCloudModelSetup: setCloudModelSetup,
      onCloudKeySubmit: (apiKey: string) => {
        void handleCloudKeySubmit(apiKey);
      },
    },
    remote: {
      remoteServers,
      discoveredRemoteServers,
      activeRemoteServerId,
      isLoadingRemoteServers,
      showAddRemoteModal,
      selectedDiscoveredServer,
      onLoadRemoteServers: () => {
        void loadRemoteServers();
      },
      onOpenAddServer: () => {
        setSelectedDiscoveredServer(null);
        setShowAddRemoteModal(true);
      },
      onAddDiscovered: (server: DiscoveredRemoteServer) => {
        void handleAddDiscoveredRemoteServer(server);
      },
      onSelectRemote: (serverId: string) => {
        void selectRemoteServer(serverId);
      },
      onSwitchToLocal: switchToLocalReadiness,
      onServerAdded: handleRemoteServerAdded,
      onAddModalOpenChange: (open: boolean) => {
        setShowAddRemoteModal(open);
        if (!open) {
          setSelectedDiscoveredServer(null);
        }
      },
    },
    hotkey,
    holdToTalk,
    capturedBareModifier,
    hotkeyCheck,
    // Hidden while the hotkey editor captures keys, so Report a problem never
    // opens behind an editor that swallows typing.
    stepError: isEditingHotkey ? null : stepError,
    isSavingHotkey,
    onContinueWithDefaultHotkey: () => {
      void continueWithDefaultHotkey();
    },
    isReportOpen,
    onReportOpenChange: setIsReportOpen,
    // Report a problem hides while the hotkey editor captures keys, so the
    // dialog never opens behind an editor that swallows typing.
    isCapturingHotkey: isEditingHotkey,
    isLeavingSetup,
    onFinishLater: () => {
      void finishLater();
    },
    onHotkeyChange: (value: string) => {
      hotkeyDraft.current += 1;
      setHotkeyHydrated(true);
      setHotkey(value);
      setCapturedBareModifier(null);
      setHotkeyCheck("off");
      setStepError(null);
    },
    onEditingChange: (editing: boolean) => {
      setIsEditingHotkey(editing);
      if (editing) {
        setHotkeyCheck("off");
        setStepError(null);
      }
    },
    onBareModifier: (spec: BareModifierSpec) => {
      hotkeyDraft.current += 1;
      setHotkeyHydrated(true);
      setCapturedBareModifier(spec);
      setHotkey("");
      setHotkeyCheck("off");
      setStepError(null);
    },
    onHoldToTalkChange: (checked: boolean) => {
      hotkeyDraft.current += 1;
      setHotkeyHydrated(true);
      setHoldToTalk(checked);
      setHotkeyCheck("off");
    },
    telemetryOptIn,
    analyticsOptIn,
    isSavingCompletion,
    onTelemetryChange: (checked: boolean) => {
      consentTouched.current.telemetry = true;
      setTelemetryOptIn(checked);
    },
    onAnalyticsChange: (checked: boolean) => {
      consentTouched.current.analytics = true;
      setAnalyticsOptIn(checked);
    },
    completeOnboarding,
    onOpenAnyway: canOpenAnyway
      ? () => {
          void openAnyway();
        }
      : undefined,
  };
}
