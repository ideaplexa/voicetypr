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
  const [capabilities, setCapabilities] = useState<ActiveStreamCapabilities | null>(null);
  const [isLoading, setIsLoading] = useState(true);
  const [isActivating, setIsActivating] = useState(false);
  const transcriptionMode = settings?.transcription_mode ?? "regular";
  const speechLanguage = settings?.speech_language;
  const liveOptIn =
    engine === "gemini" ? settings?.gemini_live_streaming : settings?.openai_realtime_streaming;
  const savedModel = settings?.current_model;
  const savedEngine = settings?.current_model_engine;
  const requestRevision = useRef(0);

  const refreshCapabilities = useCallback(() => {
    const revision = ++requestRevision.current;
    return invoke<ActiveStreamCapabilities>("get_active_stream_capabilities")
      .then((next) => {
        if (revision === requestRevision.current) {
          setCapabilities(next);
          setIsLoading(false);
        }
      })
      .catch((error) => {
        log.warn("Failed to load stream capabilities:", error);
        if (revision === requestRevision.current) {
          setCapabilities(null);
          setIsLoading(false);
        }
      });
  }, []);

  useEffect(() => {
    void refreshCapabilities();
    return () => {
      requestRevision.current++;
    };
  }, [engine, modelName, savedEngine, savedModel, speechLanguage, liveOptIn, refreshCapabilities]);

  // Some settings show in React before Rust has saved them; this follows the save.
  useTauriEvent("settings-changed", refreshCapabilities);

  // Both the tray and remote-selection commands emit this, even if the local
  // model/engine settings themselves did not change.
  useTauriEvent("sharing-status-changed", () => {
    setCapabilities(null);
    setIsLoading(true);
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
