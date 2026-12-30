import { markSettingsSource } from "@/lib/observability";
import {
  useEffect,
  useRef,
  type Dispatch,
  type SetStateAction,
} from "react";
import { toast } from "sonner";
import type { ScreenId, SettingsPane } from "@/components/navigation";
import {
  islandDestination,
  routeMainNavigation,
  type MainNavigate,
  type IslandNavigate,
} from "@/components/app/mainNavigation";
import { useEventCoordinator } from "@/hooks/useEventCoordinator";
import { updateService } from "@/services/updateService";
import { friendlyModelError } from "@/lib/friendlyErrors";
import { createLogger } from "@/lib/logger";
import { setupLeftForLater } from "@/components/onboarding/setupSteps";
import { showLicenseReason } from "@/lib/license-reason";
import { usePolishErrorEvents } from "@/components/polish/usePolishErrorEvents";
import { useEnhancementsStore } from "@/state/enhancements";

import type { SourceFilter } from "../sections/models/types";

const log = createLogger("app");

interface ErrorEventPayload {
  title?: string;
  message: string;
  severity?: "info" | "warning" | "error";
  actions?: string[];
  details?: string;
  hotkey?: string;
  error?: string;
  suggestion?: string;
}

interface UseAppEventsOptions {
  openSettingsPane?: (pane: SettingsPane) => void;
  setActiveSection: Dispatch<SetStateAction<ScreenId>>;
  setSourceFilter: (filter: SourceFilter) => void;
  /** Setup is on screen, so the trial form is setup's last step, not the License page. */
  setupOpen?: boolean;
  /** The pill shows refusals; it is off when the recording indicator is set to Never. */
  pillShown?: boolean;
  /** A trial or licence is active; the pill-off trial line goes once it is. */
  hasAccess?: boolean;
}

export function useAppEvents({
  openSettingsPane,
  setActiveSection,
  setSourceFilter,
  setupOpen = false,
  pillShown = true,
  hasAccess = false,
}: UseAppEventsOptions) {
  const { registerEvent } = useEventCoordinator("main");
  const setupOpenRef = useRef(setupOpen);
  const pillShownRef = useRef(pillShown);
  const hasAccessRef = useRef(hasAccess);
  useEffect(() => {
    setupOpenRef.current = setupOpen;
    pillShownRef.current = pillShown;
    hasAccessRef.current = hasAccess;
  }, [setupOpen, pillShown, hasAccess]);
  // The pill-off trial line belongs to setup with no access and no pill: leaving setup, gaining access or the pill ends it.
  useEffect(() => () => {
    toast.dismiss("trial-not-started");
  }, [setupOpen, pillShown, hasAccess]);
  usePolishErrorEvents();

  useEffect(() => {
    let isMounted = true;
    const unlisteners: Array<() => void> = [];

    const register = async <T>(
      eventName: string,
      handler: (payload: T) => void | Promise<void>,
    ) => {
      if (!isMounted) return;
      const unlisten = await registerEvent<T>(eventName, handler);
      if (typeof unlisten !== "function") {
        return;
      }
      if (!isMounted) {
        unlisten();
        return;
      }
      unlisteners.push(unlisten);
    };

    const setup = async () => {
      try {
        const navigate = (destination: MainNavigate) => {
          markSettingsSource(destination.telemetry_source);
          routeMainNavigation(destination, setActiveSection, setSourceFilter, openSettingsPane);
        };

        await Promise.all([
          register("navigate-to-overview", () => {
            setActiveSection("history");
          }),
          register<MainNavigate>("main-navigate", navigate),
          register<IslandNavigate>("island-navigate", (action) => {
            navigate(islandDestination(action));
          }),
          register<string | undefined>("navigate-to-settings", (pane) => {
            navigate({ screen: "settings", pane });
          }),
          register<string>("navigate-to-section", (screen) => {
            navigate({ screen });
          }),
          register<ErrorEventPayload>("hotkey-registration-failed", (data) => {
            log.error("Hotkey registration failed:", data);
            toast.error("Hotkey Registration Failed", {
              description: data.suggestion || "The hotkey is in use by another application",
              duration: 10000,
            });
          }),
          register<string>("ai-enhancement-auth-error", (message) => {
            log.error("AI authentication error:", message);
            if (typeof message === "string") {
              useEnhancementsStore.getState().setPolishError("auth", message);
            }
            toast.error(message, {
              description: message.startsWith("Sign in required — run ")
                ? "Run the sign-in command in your terminal, then retry Polish"
                : "Please update your API key in the Polish section",
            });
          }),
          register<string>("ai-enhancement-error", (message) => {
            log.warn("Polish error:", message);
            if (typeof message === "string") {
              useEnhancementsStore.getState().setPolishError("generic", message);
            }
            toast.warning(message);
          }),
          register("tray-check-updates", async () => {
            try {
              await updateService.checkForUpdatesManually();
            } catch (e) {
              log.error("Manual update check failed:", e);
              toast.error("Failed to check for updates");
            }
          }),
          register<string>("tray-action-error", (message) => {
            log.error("Tray action error:", message);
            toast.error(message);
          }),
          register<string>("parakeet-unavailable", (message) => {
            const description = friendlyModelError(
              typeof message === "string" && message.trim().length > 0
                ? message
                : "macOS blocked a speech component. Reinstall Voicetypr or try another model.",
            );
            log.error("Parakeet unavailable:", description);
            toast.error("Parakeet Unavailable", {
              description,
              duration: 8000,
            });
          }),
          register<{ title: string; message: string; action?: string; kind?: string }>(
            "license-required",
            async (data) => {
              log.debug("License required event received in AppContainer:", data);
              // Setup on screen holds the trial on its last step. The pill says why a press did nothing;
              // only with the pill off does setup say it, once, until closed.
              if (data.kind === "trial_not_started" && setupOpenRef.current) {
                if (!pillShownRef.current && !hasAccessRef.current) {
                  toast("Dictation starts with a 7-day trial", {
                    id: "trial-not-started",
                    description: "Setup offers it at the end, after your first try.",
                    duration: Infinity,
                    closeButton: true,
                  });
                }
                return;
              }
              // Navigate to License section to show license management
              setActiveSection("license");
              // Said once, on the License page it opens, whose own form and Buy now are the actions.
              if (data.kind === "trial_not_started") {
                showLicenseReason("shortcut-before-trial");
                return;
              }
              // Show a toast to inform the user
              toast.error(data.title || "License Required", {
                description: data.message || "Please purchase or restore a license to continue",
                duration: 5000,
              });
            },
          ),
          register<{ title?: string; message?: string; autoHealed?: boolean }>(
            "soniox-storage-limit",
            (data) => {
              log.info("Soniox storage limit event received");
              // Same escalation as license-required: the backend already
              // focused the main window; land on the page with the Soniox
              // stored-files card and explain inline.
              setSourceFilter("cloud");
              setActiveSection("transcription");
              toast.error(data.title || "Soniox storage limit reached", {
                description:
                  data.message ||
                  "Automatic cleanup could not free enough space. Delete stored files and try again.",
                duration: 8000,
              });
            },
          ),
          register<ErrorEventPayload>("no-models-error", async (data) => {
            log.error("No models available:", data);
            // Finished setup and a ready engine are separate: a missing engine opens History,
            // whose rows stay until it is fixed, never setup again.
            setActiveSection("history");
            toast.error(data.title || "No Models Available", {
              description:
                setupLeftForLater() !== null
                  ? "Choose a model to start dictating. Continue setup on History, or pick one in Transcription."
                  : data.suggestion ??
                    data.message ??
                    "Connect a cloud provider or download a local model in Transcription before recording.",
              duration: 8000,
            });
          }),
        ]);
      } catch (error) {
        log.error("Failed to register app event listeners:", error);
      }
    };

    void setup();

    return () => {
      isMounted = false;
      unlisteners.forEach((unlisten) => {
        if (typeof unlisten === "function") {
          unlisten();
        }
      });
    };
  }, [
    registerEvent,
    openSettingsPane,
    setActiveSection,
    setSourceFilter,
  ]);
}
