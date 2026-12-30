import { useEffect, useRef, useState } from "react";
import { getVersion } from "@tauri-apps/api/app";
import { invoke } from "@tauri-apps/api/core";
import { updateService } from "@/services/updateService";
import type { AppSettings } from "@/types";
import { loadApiKeysToCache } from "@/utils/keyring";
import { createLogger } from "@/lib/logger";

const log = createLogger("app");

export function useAppBootstrap(settings: AppSettings | null) {
  const [justUpdatedVersion, setJustUpdatedVersion] = useState<string | null>(null);
  const bootstrappedRef = useRef(false);
  const settingsRef = useRef(settings);
  const updateInitPromiseRef = useRef<Promise<void> | null>(null);

  useEffect(() => {
    settingsRef.current = settings;
  }, [settings]);

  const hasSettings = settings !== null;
  const checkUpdatesAutomatically = settings?.check_updates_automatically;
  const updateChannel = settings?.update_channel;

  // Narrow update-service lifecycle: only re-initialize when update settings change,
  // never when unrelated settings (theme, sliders, toggles, etc.) mutate.
  useEffect(() => {
    if (!hasSettings) return;
    const currentSettings = settingsRef.current;
    if (!currentSettings) return;

    const initPromise = Promise.resolve(updateService.initialize(currentSettings)).catch(
      (error) => {
        log.error("Failed to initialize update service:", error);
      },
    );
    updateInitPromiseRef.current = initPromise;

    return () => {
      if (updateInitPromiseRef.current === initPromise) {
        updateInitPromiseRef.current = null;
      }
      updateService.dispose();
    };
  }, [hasSettings, checkUpdatesAutomatically, updateChannel]);

  // One-shot startup boot effect: runs once after settings hydrate.
  useEffect(() => {
    if (!hasSettings || bootstrappedRef.current) return;
    const currentSettings = settingsRef.current;
    if (!currentSettings) return;

    bootstrappedRef.current = true;
    let cancelled = false;
    let completed = false;

    const timeoutId = window.setTimeout(() => {
      if (cancelled) return;
      loadApiKeysToCache().catch((error) => {
        log.error("Failed to load API keys to cache:", error);
      });
    }, 100);

    const boot = async () => {
      try {
        // Run cleanup once at startup if enabled
        if (currentSettings.transcription_cleanup_days) {
          await invoke("cleanup_old_transcriptions", {
            days: currentSettings.transcription_cleanup_days,
          });
        }

        // Wait for initial update-service bootstrap so distribution info is
        // populated before reading the one-shot update marker.
        if (updateInitPromiseRef.current) {
          await updateInitPromiseRef.current;
        }

        if (cancelled) return;

        // Read the running version before consuming the one-shot update marker.
        // A cancelled run (e.g. StrictMode double-mount) must leave the marker
        // available for the replacement run.
        let currentVersion: string;
        try {
          currentVersion = await getVersion();
        } catch (error) {
          log.error("Failed to read current app version:", error);
          completed = true;
          return;
        }

        if (cancelled) return;

        // Check if this exact app version was just installed. A retained marker
        // from an interrupted older update must not announce the wrong release.
        const updatedVersion = updateService.getJustUpdatedVersion?.();
        if (updatedVersion) {
          if (currentVersion !== updatedVersion) {
            log.warn(
              `Ignoring stale update marker for ${updatedVersion}; running ${currentVersion}`,
            );
          } else {
            setJustUpdatedVersion(updatedVersion);
            try {
              await invoke("focus_main_window");
            } catch {
              // Window focus is best-effort; dialog still renders.
            }
          }
        }
        completed = true;
      } catch (error) {
        log.error("Failed to initialize:", error);
      }
    };

    void boot();

    return () => {
      cancelled = true;
      clearTimeout(timeoutId);
      if (!completed) {
        bootstrappedRef.current = false;
      }
    };
  }, [hasSettings]);

  return { justUpdatedVersion, setJustUpdatedVersion };
}
