import { useSettings } from "@/contexts/SettingsContext";
import { createLogger } from "@/lib/logger";
import { useTauriEvent } from "@/hooks/useTauriEvent";
import type { ActiveStreamCapabilities, SpeechModelEngine } from "@/types";
import { getErrorMessage } from "@/utils/error";
import { invoke } from "@tauri-apps/api/core";
import { useCallback, useEffect, useRef, useState } from "react";
import { toast } from "sonner";

const log = createLogger("models");

/** Whether the active model streams, and the Realtime/Batch choice (transcription_mode). */
export function useRealtimeWords(engine: SpeechModelEngine, modelName: string) {
  const { settings, updateSettings, refreshSettings } = useSettings();
  const [isActivating, setIsActivating] = useState(false);
  const transcriptionMode = settings?.transcription_mode ?? "regular";
  const speechLanguage = settings?.speech_language;
  const liveOptIn =
    engine === "gemini" ? settings?.gemini_live_streaming : settings?.openai_realtime_streaming;
  const savedModel = settings?.current_model;
  const savedEngine = settings?.current_model_engine;
  // Capabilities belong to one source; a new source reads as loading, never as
  // the previous model's Realtime/Batch state.
  const sourceKey = [
    engine,
    modelName,
    savedEngine ?? "",
    savedModel ?? "",
    speechLanguage ?? "",
    String(liveOptIn ?? ""),
  ].join("\0");
  const [capabilityResult, setCapabilityResult] = useState<{
    sourceKey: string;
    capabilities: ActiveStreamCapabilities | null;
  } | null>(null);
  const requestRevision = useRef(0);

  const refreshCapabilities = useCallback(() => {
    const revision = ++requestRevision.current;
    const key = sourceKey;
    return invoke<ActiveStreamCapabilities>("get_active_stream_capabilities")
      .then((next) => {
        if (revision === requestRevision.current) {
          setCapabilityResult({ sourceKey: key, capabilities: next });
        }
      })
      .catch((error) => {
        log.warn("Failed to load stream capabilities:", error);
        if (revision === requestRevision.current) {
          setCapabilityResult({ sourceKey: key, capabilities: null });
        }
      });
  }, [sourceKey]);

  useEffect(() => {
    void refreshCapabilities();
    return () => {
      requestRevision.current++;
    };
  }, [refreshCapabilities]);

  // Some settings show in React before Rust has saved them; this follows the save.
  useTauriEvent("settings-changed", refreshCapabilities);

  // Both the tray and remote-selection commands emit this, even if the local
  // model/engine settings themselves did not change.
  useTauriEvent("sharing-status-changed", () => {
    setCapabilityResult(null);
    return refreshCapabilities();
  });

  const setRealtime = async (on: boolean) => {
    if (!on) {
      try {
        await updateSettings({ transcription_mode: "regular" });
        await refreshSettings();
        await refreshCapabilities();
      } catch (error) {
        log.error("Failed to switch transcription mode:", error);
        toast.error("Failed to switch Realtime words");
      }
      return;
    }
    setIsActivating(true);
    try {
      await invoke("activate_live_preview");
      await refreshSettings();
      await refreshCapabilities();
      toast.success("Realtime words on");
    } catch (error) {
      await refreshSettings();
      await refreshCapabilities();
      toast.error(getErrorMessage(error, "Realtime words could not be turned on"));
    } finally {
      setIsActivating(false);
    }
  };

  const capabilities =
    capabilityResult?.sourceKey === sourceKey ? capabilityResult.capabilities : null;
  const isLoading = capabilityResult?.sourceKey !== sourceKey;
  const streams = capabilities?.capabilities?.supports_streaming === true;
  return {
    streams,
    isLoading,
    isActivating,
    realtimeOn: streams && transcriptionMode === "live_preview",
    setRealtime,
    refresh: refreshCapabilities,
  };
}
