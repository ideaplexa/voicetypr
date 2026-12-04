import type { BareModifierSpec } from "@/components/HotkeyInput";
import {
  formatBareModifierLabel,
  isRemoteServerOnline,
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
import { isMacOS } from "@/lib/platform";
import { freeOnboardingPrimaryId, isOnboardingPrimaryRow, loadEffectivePrimaryShortcut, type EffectivePrimaryShortcut } from "@/lib/primary-shortcut";
import { shortcutKeyCaps } from "@/lib/shortcut-key-caps";
import { loneModifierShortcut } from "@/hooks/useRecordingShortcutVerdict";
import { findActivePrimaryBinding } from "@/lib/shortcut-display";
import { invoke } from "@tauri-apps/api/core";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { toast } from "sonner";
import type { ScreenId } from "@/components/navigation";
import type {
  ModifierKind,
  ModifierSide,
  RecordingShortcutVerdict,
  ShortcutBinding,
  ShortcutSettings,
} from "@/types/shortcuts";
import { isCloudModel, isLocalModel, type AppSettings, type ModelInfo } from "@/types";
import { useOfflinePreparation } from "@/components/onboarding/useOfflinePreparation";
import type { StartingPolishStyle } from "@/components/onboarding/UseStep";
import { forgetResumeStep, rememberResumeStep, savedResumeStep, walkSteps } from "@/components/onboarding/setupSteps";
import { placeInForce, placeToApply, type Applied, type NativePlace, type PlaceOutcome } from "@/components/onboarding/placeExits";

// Matches the backend default (FALLBACK_PRIMARY in commands/shortcuts.rs).
const defaultHotkey = () => (isMacOS ? "Alt+Space" : "Control+Space");

const log = createLogger("onboarding");

// Backend errors come back from invoke() as plain strings that may carry key
// names or file details, so only a coarse kind is logged and shown.
/** The backend rule refused the shortcut; its message is the user's reason. */
class ShortcutRefused extends Error {}

function describeSaveError(error: unknown): { kind: string; message: string } {
  if (error instanceof ShortcutRefused) return { kind: "refused", message: error.message };
  const raw = error instanceof Error ? error.message : typeof error === "string" ? error : "";
  if (/^Invalid (key combination|shortcut format|hotkey)|modifier-only|Escape is reserved/.test(raw)) {
    return { kind: "invalid_key", message: "Voicetypr can’t use that key as a shortcut." };
  }
  if (/duplicates|are the same|Duplicate enabled/.test(raw)) {
    return { kind: "conflict", message: "That shortcut is already used by another Voicetypr shortcut." };
  }
  if (/settings store|save settings/i.test(raw)) {
    return { kind: "settings_save", message: "Voicetypr couldn’t save your settings." };
  }
  return { kind: "unknown", message: "Voicetypr couldn’t save your shortcut." };
}
const NO_DOWNLOAD_ERRORS: Readonly<Record<string, string>> = Object.freeze({});

export function useOnboardingDesktop({
  onCompletionStart,
  onCompletionError,
  onComplete,
  onOpenAnyway,
  modelManagement,
  previewStep,
  licenseStatus,
}: OnboardingDesktopProps) {
  const needsTrial = licenseStatus?.status !== "licensed" && licenseStatus?.status !== "trial";
  const { settings, updateSettings, inSaveQueue, adoptSaved } = useSettings();
  const preparation = useOfflinePreparation(modelManagement);
  const {
    permissionStatus: microphonePermissionStatus,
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
    downloadErrors = NO_DOWNLOAD_ERRORS,
    cancelDownload,
    isLoading,
  } = modelManagement;

  // Setup reopens where the user left it, by Finish later or by quitting.
  const [currentStep, setCurrentStep] = useState<Step>(() => previewStep ?? savedResumeStep() ?? "promise");
  const [stepError, setStepError] = useState<string | null>(null);
  const [isReportOpen, setIsReportOpen] = useState(false);
  const [canOpenAnyway, setCanOpenAnyway] = useState(false);
  const goTo = useCallback((step: Step) => {
    setStepError(null);
    setCurrentStep(step);
  }, []);
  useEffect(() => {
    if (!previewStep) rememberResumeStep(currentStep);
  }, [currentStep, previewStep]);
  // A step that no longer applies is passed over: Buy and the trial page with
  // access, the trial page before "Start 7-day trial", and the deeper path
  // unless the fork chose it.
  const [wantsTrial, setWantsTrial] = useState(false);
  const [wantsTour, setWantsTour] = useState(false);
  const [wantsUse, setWantsUse] = useState(false);
  const paid = (step: Step) => step === "buy" || step === "trial";
  const passedOver = (step: Step) =>
    (paid(step) && !needsTrial) || (step === "trial" && !wantsTrial) || (step === "tour" && !wantsTour) || (step === "use" && !wantsUse);
  const walk = (from: Step, by: 1 | -1) => walkSteps(from, by, passedOver);
  const after = (step: Step) => walk(step, 1);
  const before = (step: Step) => walk(step, -1);
  // Sharing is opt-in: the box starts unticked unless the user already chose.
  const [telemetryOptIn, setTelemetryOptIn] = useState(false);
  // Asked once: only when no sharing choice is stored; unknown after a failed read.
  const [consentRequired, setConsentRequired] = useState<boolean | null>(null);
  const [sourceType, setSourceType] = useState<SourceType>(() =>
    isCloudEngine(settings?.current_model_engine ?? "") ? "cloud" : "local",
  );
  const [hotkey, setHotkey] = useState(() => settings?.hotkey || "");
  const [isEditingHotkey, setIsEditingHotkey] = useState(false);
  const [capturedBareModifier, setCapturedBareModifier] = useState<BareModifierSpec | null>(null);
  const [isRequestingPermission, setIsRequestingPermission] = useState<string | null>(null);
  const [accessibilityRequested, setAccessibilityRequested] = useState(false);
  const [remoteServers, setRemoteServers] = useState<SavedConnection[]>([]);
  const [activeRemoteServerId, setActiveRemoteServerId] = useState<string | null>(null);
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
  const setRoute = (serverId: string | null) => {
    routeChanges.current += 1;
    const next = routeQueue.current.catch(() => undefined).then(() => invoke("set_active_remote_server", { serverId }))
      .then((result) => {
        if (serverId === null) intendedRoute.current = null;
        setAppliedPeer(serverId);
        return result;
      }, async (error: unknown) => {
        // A failed change may still have moved the backend's route: show what it is now,
        // but keep the route to fall back on, so a failed pick is never retried as its own rollback.
        const live = await invoke<string | null>("get_active_remote_server").catch(() => undefined);
        if (live !== undefined) setAppliedPeer(live ?? null);
        throw error;
      })
      .finally(() => {
        routeChanges.current += 1;
      });
    routeQueue.current = next;
    return next;
  };
  // A place from Where, applied natively in the same queue as every other route change.
  const applyPlace = (place: NativePlace) => {
    routeChanges.current += 1;
    const next = routeQueue.current.catch(() => undefined)
      .then(() => invoke<PlaceOutcome>("apply_dictation_place", { place }))
      .finally(() => {
        routeChanges.current += 1;
      });
    routeQueue.current = next;
    return next;
  };
  const [isLoadingRemoteServers, setIsLoadingRemoteServers] = useState(false);
  const [showAddRemoteModal, setShowAddRemoteModal] = useState(false);
  const [discoveredRemoteServers, setDiscoveredRemoteServers] = useState<DiscoveredRemoteServer[]>(
    [],
  );
  const [selectedDiscoveredServer, setSelectedDiscoveredServer] =
    useState<DiscoveredRemoteServer | null>(null);
  const [isSavingCompletion, setIsSavingCompletion] = useState(false);
  const [holdToTalk, setHoldToTalk] = useState(settings?.recording_mode === "push_to_talk");
  const [cloudModelSetup, setCloudModelSetup] = useState<string | null>(null);
  const [isSavingCloudKey, setIsSavingCloudKey] = useState(false);
  const [hotkeyHydrated, setHotkeyHydrated] = useState(() => Boolean(settings?.hotkey));
  const [previousSettings, setPreviousSettings] = useState(settings);
  const sourceChosenByUser = useRef(false);

  // A relaunched onboarding keeps a choice the user already made.
  useEffect(() => {
    let cancelled = false;
    invoke<{ enabled: boolean; consent_required?: boolean } | null>("get_telemetry_status")
      .then((telemetry) => {
        if (cancelled) return;
        const answered = telemetry?.consent_required === false;
        setConsentRequired(!answered);
        if (answered) setTelemetryOptIn(telemetry.enabled);
      })
      .catch((error) => {
        log.error("Failed to read stored privacy choices:", error);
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
      status: microphonePermissionStatus,
    } as PermissionState,
    accessibility: {
      status:
        hasAccessPermission === null ? "checking" : hasAccessPermission ? "granted"
          : accessibilityRequested ? "denied" : "not_determined",
    } as PermissionState,
  };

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
    (name: string) => models[name]?.downloaded === true && !models[name]?.requires_setup && !verifyingModels.has(name),
    [models, verifyingModels],
  );
  const localReady = Boolean(
    sourceType === "local" &&
    selectedModelName &&
    selectedModel &&
    isLocalModel(selectedModel) &&
    settings?.current_model_engine === selectedModel.engine &&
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

      const allServers = savedServers;

      // A refresh that started before a newer choice, or races a selection, keeps the screen's own route.
      if (choice === sourceChoice.current && changes === routeChanges.current && pendingRemoteNow.current === 0) {
        intendedRoute.current = activeServer;
        setActiveRemoteServerId(activeServer);
        setAppliedPeer(activeServer);
      }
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
    if (currentStep !== "try" && currentStep !== "permissions" && currentStep !== "shortcut" && currentStep !== "done") return;
    void checkPermissions();
  }, [currentStep, checkPermissions]);

  useEffect(() => {
    if (currentStep !== "try" && currentStep !== "permissions") return;
    const handleFocus = () => {
      void checkPermissionsRef.current();
    };

    window.addEventListener("focus", handleFocus);
    return () => window.removeEventListener("focus", handleFocus);
  }, [currentStep]);

  useEffect(() => {
    if (sourceType !== "remote") return;
    void (async () => {
      await Promise.resolve();
      await loadRemoteServers();
    })();
  }, [sourceType, loadRemoteServers]);

  const [sourceRestored, setSourceRestored] = useState(false);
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
        if (!cancelled) setAppliedPeer((known) => (known === undefined ? serverId ?? null : known));
        if (!cancelled && changes === routeChanges.current) intendedRoute.current = serverId ?? null;
        if (!cancelled && serverId && sourceChoice.current === 0) {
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
    void invoke<ShortcutSettings>("get_shortcut_settings")
      .then((shortcutSettings) => {
        if (cancelled) return;
        const primary = findActivePrimaryBinding(shortcutSettings.bindings);
        if (primary?.modifier) {
          setCapturedBareModifier(primary.modifier);
          setHotkey("");
          setHoldToTalk(primary.action === "hold_to_record");
        } else {
          setHotkey(defaultHotkey());
        }
        setHotkeyHydrated(true);
      })
      .catch((error) => {
        if (cancelled) return;
        log.error("[OnboardingDesktop] Failed to restore configured hotkey:", error);
        setHotkey(defaultHotkey());
        setHotkeyHydrated(true);
      });
    return () => {
      cancelled = true;
    };
  }, [settings, hotkeyHydrated]);

  const confirmSource = (nextSourceType: SourceType) => {
    sourceChosenByUser.current = true;
    sourceChoice.current += 1;
    if (nextSourceType !== "local") preparation.leaveLocal();
    // A radio click is a draft: it writes nothing and leaves the route to fall back on as it is.
    // A selection still on its way lands as stale and puts that route back (activateRemote).
    setSourceType(nextSourceType);
  };

  const requestPermission = async (type: "microphone" | "accessibility") => {
    setIsRequestingPermission(type);
    try {
      if (type === "microphone") {
        if (microphonePermissionStatus === "not_determined") await requestMicPermission();
        else await invoke("open_microphone_settings");
      } else {
        if (!accessibilityRequested) {
          setAccessibilityRequested(true);
          await requestAccessPermission();
        } else await invoke("open_accessibility_settings");
      }
    } catch (error) {
      log.error(`Failed to request ${type} permission:`, error);
    } finally {
      setIsRequestingPermission(null);
    }
  };

  // Asks on first use; afterwards only System Settings can change the answer.
  const ensureMicrophone = async () => {
    if (microphonePermissionStatus === "not_determined") return requestMicPermission();
    await requestPermission("microphone");
    return false;
  };

  const selectModel = async (modelName: string, source: "local" | "cloud") => {
    const info: ModelInfo | undefined = models[modelName];
    // A cloud provider is known from the app's own list even before the model list reloads.
    const engine = info?.engine ?? (source === "cloud" ? getCloudProviderByModel(modelName)?.engine : undefined);
    if (!engine) throw new Error("That model is not available");
    sourceChosenByUser.current = true;
    const choice = ++sourceChoice.current;
    await setRoute(null);
    // A source chosen while the route was clearing stays chosen.
    if (choice !== sourceChoice.current) return;
    setActiveRemoteServerId(null);
    setSourceType(source);
    await updateSettings({
      current_model: modelName,
      current_model_engine: engine,
    });
  };


  const selectCloudModel = (modelName: string) => selectModel(modelName, "cloud");

  const handleCloudKeySubmit = async (apiKey: string) => {
    if (!activeCloudProvider) return;
    setIsSavingCloudKey(true);
    const choice = sourceChoice.current;
    try {
      await activeCloudProvider.addKey(apiKey);
      await loadModels();
      // A source chosen while the key was saving stays chosen.
      if (choice === sourceChoice.current) await selectCloudModel(activeCloudProvider.modelName);
      setCloudModelSetup(null);
      setStepError(null);
      toast.success(`${activeCloudProvider.providerName} connected`);
    } catch (error) {
      log.error(`Connecting a cloud provider failed (${describeSaveError(error).kind})`);
      setStepError(`Voicetypr couldn’t connect ${activeCloudProvider.providerName}.`);
    } finally {
      setIsSavingCloudKey(false);
    }
  };

  // Back and Continue wait while any remote add or selection is on its way to the backend.
  const [pendingRemote, setPendingRemote] = useState(0);
  const selectingRemote = pendingRemote > 0;
  const whilePending = async <T,>(work: () => Promise<T>) => {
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
        void preparation.reapplyLanguage().catch(() => toast.error("Could not save your language. Try again."));
      } else if (queuedRemote.current === 0) {
        // A late or failed selection puts the backend back on the screen's route,
        // unless a newer one is queued; Back and Continue wait for it.
        await setRoute(intendedRoute.current).catch((error) =>
          log.error("[OnboardingDesktop] Failed to restore the network route:", error));
      }
      if (failure) throw failure;
      return accepted;
    });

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
    confirmSource("remote");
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
    confirmSource("remote");
    const current = sourceChoice.current;
    void activateRemote(server.id, current).catch((error) => {
      log.error("[OnboardingDesktop] Failed to activate remote server:", error);
      if (current !== sourceChoice.current) return;
      setActiveRemoteServerId(intendedRoute.current);
      toast.error("Remote Voicetypr was added, but could not be selected");
    });
    return true;
  };

  // The choice the add-by-address dialog was opened under.
  const dialogChoice = useRef(0);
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
      const added = await whilePending(() => invoke<SavedConnection>("add_remote_server", {
        host: server.host,
        port: server.port,
        password: null,
        name: server.name,
      }));
      if (handleRemoteServerAdded(added, choice)) toast.success(`${server.name} selected`);
    } catch (error) {
      log.error("[OnboardingDesktop] Failed to add discovered remote server:", error);
      toast.error(error instanceof Error ? error.message : "Failed to add remote Voicetypr");
    }
  };

  const saveHotkeySettings = async () => {
    const currentSettings = await invoke<ShortcutSettings>("get_shortcut_settings");
    const savedPrimary = findActivePrimaryBinding(currentSettings?.bindings ?? []);
    // The user's own saved shortcut is kept as it is, even one the rule now refuses.
    const keptPrimary =
      capturedBareModifier &&
      savedPrimary?.modifier?.modifier === capturedBareModifier.modifier &&
      savedPrimary.modifier.side === capturedBareModifier.side &&
      (savedPrimary.action === "hold_to_record") === holdToTalk
        ? savedPrimary
        : null;
    const keptCombo = !capturedBareModifier && hotkey === settings?.hotkey;
    // Ask the rule before any write, so a refused shortcut never clears the working one.
    if ((capturedBareModifier || hotkey) && !keptPrimary && !keptCombo) {
      const verdict = await invoke<RecordingShortcutVerdict>("check_recording_shortcut", {
        shortcut: capturedBareModifier
          ? loneModifierShortcut(capturedBareModifier, holdToTalk)
          : { kind: "combo", shortcut: hotkey },
      });
      if (!verdict.ok) throw new ShortcutRefused(verdict.message);
    }
    if (capturedBareModifier) {
      // ── Bare modifier path ────────────────────────────────────────────
      // 1. Unregister (and clear) any existing primary global shortcut.
      //    set_global_shortcut("") is the backend's "clear primary" contract.
      await invoke("set_global_shortcut", { shortcut: "" });

      // 2. Upsert the native binding with the stable id, action determined by Hold to talk.
      //    holdToTalk ON  → modifier_hold / hold_to_record (PTT).
      //    holdToTalk OFF → isolated_tap / toggle_recording (single tap to toggle).
      //    A kept saved shortcut leaves the binding list exactly as it is.
      // Saves replace every row the engine counts as the primary (renamed `-N` copies
      // included) and leave other bindings alone, as the native primary writer does.
      const otherBindings = (currentSettings?.bindings ?? []).filter((b) => !isOnboardingPrimaryRow(b));
      const primaryId = freeOnboardingPrimaryId(otherBindings);
      const newBinding: ShortcutBinding = holdToTalk
        ? {
            id: primaryId,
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
            id: primaryId,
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
      if (!keptPrimary) {
        await invoke("update_shortcut_settings", {
          settings: {
            bindings: [
              ...otherBindings,
              newBinding,
            ],
          },
        });
      }

      // 3. Persist the remaining settings.
      await updateSettings({
        hotkey: "",
        recording_mode: holdToTalk ? "push_to_talk" : "toggle",
      });
    } else {
      // ── Combo / safe single-key path ──────────────────────────────────
      // 1. Register the new primary shortcut (also saves hotkey to store).
      await invoke("set_global_shortcut", { shortcut: hotkey });

      // 2. Remove any onboarding-created HoldToRecord binding so there is
      //    never BOTH a primary global shortcut and a modifier_hold binding.
      const currentSettings = await invoke<ShortcutSettings>("get_shortcut_settings");
      if ((currentSettings?.bindings ?? []).some((b) => isOnboardingPrimaryRow(b))) {
        await invoke("update_shortcut_settings", {
          settings: {
            bindings: (currentSettings?.bindings ?? []).filter((b) => !isOnboardingPrimaryRow(b)),
          },
        });
      }

      // 3. Persist the remaining settings.
      await updateSettings({
        hotkey,
        recording_mode: holdToTalk ? "push_to_talk" : "toggle",
      });
    }
  };

  /** Saves the shortcut on screen; on failure the step shows why and how to go on. */
  const saveShortcut = async () => {
    const before = await loadEffectivePrimaryShortcut().catch(() => null);
    try {
      await saveHotkeySettings();
    } catch (error) {
      const { kind, message } = describeSaveError(error);
      log.error(`Shortcut save failed (${kind})`);
      setStepError(await afterFailedShortcutSave(message, before));
      return false;
    }
    setStepError(null);
    return true;
  };

  // A save can fail part-way, so the step reads back the shortcut that records
  // now and says it wasn't changed only when it is the one from before the save.
  const afterFailedShortcutSave = async (reason: string, before: EffectivePrimaryShortcut | null) => {
    const after = await loadEffectivePrimaryShortcut().catch(() => null);
    const describe = (primary: EffectivePrimaryShortcut | null) => {
      const modifier = primary?.binding?.modifier;
      const keys = modifier
        ? formatBareModifierLabel(modifier)
        : shortcutKeyCaps(primary?.hotkey, isMacOS ? "darwin" : "windows").join(" + ");
      return keys && `${keys}${primary?.mode === "hold" ? " (hold to talk)" : ""}`;
    };
    const label = describe(after);
    if (!label) return reason;
    return describe(before) === label
      ? `${reason} Your shortcut wasn’t changed: Voicetypr still records with ${label}.`
      : `${reason} Voicetypr now records with ${label}.`;
  };

  // With no saved shortcut the trigger engine binds this default anyway
  // (FALLBACK_PRIMARY), so it is saved explicitly and every screen shows the
  // shortcut that actually works. Resolves to whether it was saved.
  const chooseDefaultShortcut = async () => {
    const fallback = defaultHotkey();
    let saved = "";
    try {
      await invoke("set_global_shortcut", { shortcut: fallback });
      const currentSettings = await invoke<ShortcutSettings>("get_shortcut_settings");
      if ((currentSettings?.bindings ?? []).some((b) => isOnboardingPrimaryRow(b))) {
        await invoke("update_shortcut_settings", {
          settings: {
            bindings: (currentSettings?.bindings ?? []).filter((b) => !isOnboardingPrimaryRow(b)),
          },
        });
      }
      await updateSettings({ hotkey: fallback, recording_mode: "toggle" });
      saved = fallback;
    } catch (error) {
      // Still move on: a broken save never traps the user on this step; the next screen says so.
      log.error(`Saving the default shortcut failed (${describeSaveError(error).kind})`);
    }
    setHotkeyHydrated(true);
    if (saved) {
      setHotkey(saved);
      setCapturedBareModifier(null);
      setHoldToTalk(false);
    } else {
      // Show what the engine binds now, key and mode, as it resolves them.
      try {
        const effective = await loadEffectivePrimaryShortcut();
        if (!effective.hotkey && effective.binding?.modifier) {
          setCapturedBareModifier(effective.binding.modifier);
          setHotkey("");
        } else {
          setCapturedBareModifier(null);
          setHotkey(effective.hotkey || fallback);
        }
        setHoldToTalk(effective.mode === "hold");
      } catch {
        setCapturedBareModifier(null);
        setHotkey(fallback);
        setHoldToTalk(false);
      }
    }
    setStepError(null);
    // A late answer never undoes the user going Back meanwhile.
    setCurrentStep((step) => (step === "shortcut" ? after("shortcut") : step));
    return Boolean(saved);
  };

  // Saves the privacy choice as it is now before leaving, so a box changed
  // after the failed finish is never lost.
  const openAnyway = async () => {
    setIsSavingCompletion(true);
    try {
      if (consentRequired) await invoke("set_telemetry_consent", { enabled: telemetryOptIn });
    } catch (error) {
      log.error(`Saving the privacy choice failed (${describeSaveError(error).kind})`);
      setCanOpenAnyway(false);
      setStepError("Voicetypr couldn’t save your privacy choice.");
      return;
    } finally {
      setIsSavingCompletion(false);
    }
    onOpenAnyway?.();
  };

  const handleGpuToggle = async (checked: boolean) => {
    await updateSettings({ transcription_acceleration: checked ? "auto" : "cpu" });
  };

  const completeOnboarding = async (open?: ScreenId) => {
    setIsSavingCompletion(true);
    onCompletionStart?.(open);
    let privacySaved = false;
    try {
      // Persist privacy choices before publishing onboarding completion. The
      // settings context updates optimistically, so setting onboarding_completed
      // first would mount the main app's consent dialog while these writes were
      // still pending. That dialog would then retain the old default-on state.
      if (consentRequired) await invoke("set_telemetry_consent", { enabled: telemetryOptIn });
      privacySaved = true;


      await updateSettings({ onboarding_completed: true }, { publishAfterSave: true });
      forgetResumeStep();
      onComplete(open);

      try {
        await invoke("record_onboarding_completed");
      } catch (analyticsError) {
        // Capturing the acknowledgement event is best-effort. The consent
        // choices themselves have already been persisted successfully.
        log.error("Failed to record onboarding completion:", analyticsError);
      }
    } catch (error) {
      onCompletionError?.();
      log.error(`Failed to complete onboarding (${describeSaveError(error).kind})`);
      // Leaving setup is offered only once the privacy choice is saved, so an
      // opt-out is never lost on the way into the app.
      setCanOpenAnyway(privacySaved);
      setStepError(
        privacySaved ? "Voicetypr couldn’t save that setup is finished." : "Voicetypr couldn’t save your privacy choice.",
      );
    } finally {
      setIsSavingCompletion(false);
    }
  };

  // An explicit pick wins over an automatic start still waiting on the network.
  const picks = useRef(0);
  const prepareLocal = async () => {
    if (!preparation.recommended) return false;
    const recommended = preparation.recommended;
    const pick = picks.current;
    // The route was ended when This Mac was continued; starting a model never ends a route by itself.
    if (pick !== picks.current) return true;
    await preparation.prepare(recommended);
    return true;
  };

  // One automatic start per model, so a cancelled download stays cancelled
  // while a model chosen for another language still starts.
  const preparingStarted = useRef<string | null>(null);
  const startPreparing = () => {
    const target = preparation.recommended;
    if (!target || preparingStarted.current === target || sourceReady || models[target]?.downloaded) return;
    preparingStarted.current = target;
    void prepareLocal().catch(() => {
      preparingStarted.current = null;
    });
  };

  const startPreparingRef = useRef(startPreparing);
  useEffect(() => {
    startPreparingRef.current = startPreparing;
  });
  // The on-device engine starts downloading on the model step, where its progress shows.
  useEffect(() => {
    if (currentStep === "engine" && sourceType === "local" && sourceRestored) startPreparingRef.current();
  }, [currentStep, sourceType, sourceRestored, preparation.recommended]);

  /**
   * `applyNow`: Polish can run here, so the pick becomes the style of the very next dictation.
   * `keepForOwnProvider`: also keep it as the style a provider of the user's own starts in.
   */
  const chooseStartingStyle = async (
    style: StartingPolishStyle | null,
    { applyNow, keepForOwnProvider }: { applyNow: boolean; keepForOwnProvider: boolean },
  ) => {
    if (style && applyNow) await invoke("update_enhancement_options", { options: { preset: style } });
    // No pick keeps whatever is saved, so passing through again never erases an earlier pick.
    if (style && (!applyNow || keepForOwnProvider)) await updateSettings({ starting_polish_style: style });
    setCurrentStep(after("use"));
  };

  const handleNext = async () => {
    try {

      if (currentStep === "engine") {
        if (preparation.savingLanguage) return;
        try {
          if (sourceType === "local" && !sourceReady) {
            if (models[preparation.recommended ?? ""]?.downloaded) await prepareLocal();
            else startPreparing();
          }
          await leaveSource();
        } catch (error) {
          log.error(`Leaving the engine step failed (${describeSaveError(error).kind})`);
          setStepError("Voicetypr couldn’t set up where dictation runs.");
          return;
        }
        setStepError(null);
        setCurrentStep(after("engine"));
        return;
      }

      if (currentStep === "shortcut") {
        if (!(await saveShortcut())) return;
        setCurrentStep(after("shortcut"));
        return;
      }

      if (currentStep === "source") {
        // Continuing accepts the source on screen, so a saved computer read late never replaces it.
        sourceChosenByUser.current = true;
        sourceChoice.current += 1;
        setSourceType(sourceType);
        // The only exit from Where that writes (placeExits.ts): one native call applies
        // the place and answers with what is in force, failure included.
        const place = placeToApply("continue", sourceType);
        if (place) {
          let outcome: PlaceOutcome | undefined;
          try {
            // In turn with this window's saves: those queued before land first, and any queued
            // meanwhile (a language save) builds its snapshot only after the engine is adopted.
            outcome = await (inSaveQueue ?? ((work) => work()))(async () => {
              const answer = await applyPlace(place);
              // The engine as the backend saved it, on any outcome, taken without saving again.
              adoptSaved?.({ current_model: answer.model, current_model_engine: answer.engine });
              return answer;
            });
          } catch (error) {
            log.error(`Leaving the source step failed (${describeSaveError(error).kind})`);
          }
          if (outcome) {
            intendedRoute.current = outcome.peer;
            setAppliedPeer(outcome.peer);
            setActiveRemoteServerId(outcome.peer);
          }
          if (!outcome || outcome.failed) {
            setStepError(outcome?.failed === "stop-cloud"
              ? "Voicetypr couldn’t stop the cloud engine on this Mac."
              : "Voicetypr couldn’t switch dictation away from the other computer.");
            return;
          }
        }
        setStepError(null);
      }
      if (currentStep === "language" && preparation.savingLanguage) return;
      setCurrentStep(after(currentStep));
    } catch (error) {
      log.error("Failed to advance onboarding:", error);
      toast.error(error instanceof Error ? error.message : "Failed to continue onboarding");
    }
  };

  // Leaving the source steps either way: a remote server stays active only when
  // it is the chosen source, so "this Mac" never sends audio to the network.
  // The backend's route is cleared whatever the screen last loaded, so a late
  // refresh can never leave a network computer active behind "this Mac".
  const leaveSource = async () => {
    if (sourceType === "remote") return;
    await setRoute(null);
    setActiveRemoteServerId(null);
  };

  // What the backend has in force, for placeWrites and the screen after an exit that writes nothing.
  const appliedOf = (peer: string | null, saved: Pick<AppSettings, "current_model" | "current_model_engine">): Applied => ({
    known: true,
    peer,
    // A local model that isn't ready runs nothing, so it counts as none.
    engine: isCloudEngine(saved.current_model_engine ?? "") ? "cloud"
      : saved.current_model && isModelReady(saved.current_model) ? "local" : "none",
  });
  const applied: Applied = appliedPeer === undefined || !settings ? { known: false } : appliedOf(appliedPeer, settings);
  // Picks not yet sent no longer apply; a key save or peer selection in flight lands as stale.
  const dropPicks = () => {
    sourceChoice.current += 1;
    picks.current += 1;
  };
  // A download started here takes over on arrival only when nothing else is in force to replace.
  const somethingInForce = applied.known && (applied.peer !== null || applied.engine !== "none");
  // Skip and Back: drop picks (and a download's takeover of what is in force) and show the
  // place in force, read again so a computer chosen from the tray meanwhile is never missed.
  const restorePlace = async () => {
    dropPicks();
    const live = await invoke<string | null>("get_active_remote_server").catch(() => undefined);
    const peer = live === undefined ? appliedPeer ?? null : live ?? null;
    if (live !== undefined) {
      // What is in force now is also what a later failed pick falls back to.
      setAppliedPeer(peer);
      intendedRoute.current = peer;
      setActiveRemoteServerId(peer);
    }
    const now: Applied = settings ? appliedOf(peer, settings) : applied;
    if (now.known && (now.peer !== null || now.engine !== "none")) preparation.leaveLocal();
    const inForce = placeInForce(now);
    if (inForce) setSourceType(inForce);
    return now;
  };

  const handleBack = async () => {
    if (pendingRemoteNow.current > 0) return;
    // Back only moves: a place picked on Where applies on Continue, never on the way back.
    if (currentStep === "source") {
      await restorePlace();
      setCurrentStep(before("source"));
      return;
    }
    // A key save or peer selection still on its way from Engine no longer applies.
    if (currentStep === "engine") dropPicks();
    if (currentStep === "use") setWantsUse(false);
    setStepError(null);
    setCurrentStep(before(currentStep));
  };

  const canProceed = () => {
    switch (currentStep) {
      case "language":
      case "engine":
        return !preparation.savingLanguage;
      case "permissions":
        return !isMacOS || permissions.microphone.status === "granted";
      case "shortcut":
        return !isEditingHotkey;
      default:
        return true;
    }
  };

  const nextDisabled = selectingRemote || !canProceed();

  return {
    currentStep,
    chooseStartingStyle,
    isEditingHotkey,
    goTo,
    sourceType,
    preparation,
    sourceReady,
    /** A source picked on screen; ignored while a network computer is still being added or selected. */
    confirmSource: (nextSourceType: SourceType) => {
      if (pendingRemoteNow.current > 0) return;
      confirmSource(nextSourceType);
    },
    after,
    /** The fork after the result: the deeper path (10a first when Polish is on, then the tour), or straight on. */
    leaveFork: (deeper: boolean, withStyle: boolean) => {
      setWantsTour(deeper);
      setWantsUse(deeper && withStyle);
      setCurrentStep(!deeper ? walk("tour", 1) : withStyle ? "use" : "tour");
    },
    /** From Buy: the name and email page that starts the trial. */
    chooseTrial: () => {
      setWantsTrial(true);
      setCurrentStep("trial");
    },
    handleBack,
    handleNext,
    nextDisabled,
    selectingRemote,
    permissions,
    isRequestingPermission,
    requestPermission,
    ensureMicrophone,
    local: {
      localModelNames,
      recommendedModel: preparation.bestMatch,
      preparing: preparation.name,
      language: preparation.language,
      models,
      downloadProgress,
      verifyingModels,
      downloadErrors,
      currentModel: settings?.current_model,
      isLoading,
      hasDownloadedLocalModel,
      localReady,
      transcriptionAcceleration: settings?.transcription_acceleration,
      onDownload: preparation.download,
      onSelectLocal: (name: string) => {
        picks.current += 1;
        confirmSource("local");
        void preparation.prepare(name).catch(() => toast.error("Could not prepare this model. Try again."));
      },
      onCancelDownload: (name: string) => {
        preparation.forget(name);
        void cancelDownload(name);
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
        void selectCloudModel(name).catch(() => toast.error("Couldn’t switch to that provider. Try again."));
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
    hotkey,
    holdToTalk,
    capturedBareModifier,
    onHotkeyChange: (value: string) => {
      setHotkeyHydrated(true);
      setHotkey(value);
      setCapturedBareModifier(null);
    },
    onEditingChange: (editing: boolean) => {
      setIsEditingHotkey(editing);
      if (editing) setStepError(null);
    },
    onBareModifier: (spec: BareModifierSpec) => {
      setHotkeyHydrated(true);
      setCapturedBareModifier(spec);
      setHotkey("");
    },
    onHoldToTalkChange: setHoldToTalk,
    saveShortcut,
    chooseDefaultShortcut,
    defaultShortcut: defaultHotkey(),
    // Hidden while the shortcut editor captures keys, so Report a problem never
    // opens behind an editor that swallows typing.
    stepError: isEditingHotkey ? null : stepError,
    /** Names why the step on screen failed; its notice offers the way on. */
    failStep: setStepError,
    /** What is in force; an exit other than Continue writes nothing and shows it again (placeExits.ts). */
    applied,
    restorePlace,
    /** Finish later: picks in flight stop applying, and nothing on screen changes on the way out. */
    leavePlace: () => {
      dropPicks();
      if (somethingInForce) preparation.leaveLocal();
    },
    isReportOpen,
    onReportOpenChange: setIsReportOpen,
    onOpenAnyway: canOpenAnyway && onOpenAnyway ? () => void openAnyway() : undefined,
    telemetryOptIn,
    consentRequired,
    isSavingCompletion,
    onTelemetryChange: setTelemetryOptIn,
    completeOnboarding,
  };
}
